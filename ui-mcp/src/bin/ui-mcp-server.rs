//! Servidor MCP manual sobre stdio (binario `ui-mcp-server`).
//!
//! Implementa el subset MCP que el caso de uso necesita, sin rmcp ni tokio:
//! handshake legacy con negociación de `protocolVersion` (soporta
//! `2024-11-05`, `2025-03-26` y `2025-06-18`), `tools/list` con 4 tools y
//! `tools/call` con resultados `content`/`isError`. NADA sale por stdout
//! salvo JSON-RPC; los logs van por stderr con prefijo `[server]`.
//!
//! ## Ciclo de vida del viewer
//!
//! * Al ARRANCAR no abre ventana: el viewer se lanza perezosamente en la
//!   primera tool que lo necesita (`ensure_viewer`), localizando el binario
//!   por `UI_MCP_VIEWER_PATH` o como hermano del exe actual.
//! * Cada tool serializa un `ToViewer` al stdin del hijo y espera la
//!   `FromViewer` con el MISMO `req` por su stdout (timeout 10 s): jamás
//!   responde "aplicado" sin ack del viewer (el coalescing de la señal de
//!   versión del motor lo exige).
//! * `load_doc`/`apply_mutation` actualizan el documento autoritativo SOLO
//!   tras el `Applied`.
//! * Muerte inesperada del viewer → la tool devuelve `viewer died`; la
//!   PRÓXIMA llamada relanza el viewer (lazy respawn) cargando el documento
//!   vigente antes de servir la tool.
//! * EOF en NUESTRO stdin → `Shutdown` al viewer, espera de gracia 3 s,
//!   kill si sigue vivo, salida 0.

use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use ui_mcp::doc::{Document, Mutation};
use ui_mcp::protocol::{FromViewer, ToViewer, read_line_message, write_line_message};

/// Versión MCP que este servidor declara por defecto.
const PROTOCOL_VERSION: &str = "2025-06-18";
/// Versiones de protocolo que este servidor acepta negociar (echo de la
/// pedida); fuera de esta lista se responde con [`PROTOCOL_VERSION`].
const SUPPORTED_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
/// Timeout de espera del ack del viewer por tool.
const TOOL_TIMEOUT: Duration = Duration::from_secs(10);
/// Gracia de salida del viewer tras el Shutdown del EOF.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

/// Error de ejecución de una tool (viaja como resultado `isError: true`).
#[derive(Debug)]
enum ToolError {
    /// No se encontró el binario del viewer.
    NoViewerBinary(String),
    /// Falló el spawn del viewer.
    Spawn(io::Error),
    /// Falló la escritura al stdin del viewer.
    Write(io::Error),
    /// El viewer no respondió dentro de [`TOOL_TIMEOUT`].
    Timeout,
    /// El viewer murió inesperadamente (la próxima tool lo relanza).
    Died,
    /// Respuesta con el req correcto pero variante inesperada.
    Unexpected(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoViewerBinary(path) => write!(
                f,
                "no encontré el binario ui-mcp-viewer (buscado en: {path}); define UI_MCP_VIEWER_PATH o compila el workspace",
            ),
            Self::Spawn(error) => write!(f, "no pude lanzar el viewer: {error}"),
            Self::Write(error) => write!(f, "fallo escribiendo al viewer: {error}"),
            Self::Timeout => write!(
                f,
                "el viewer no respondió en {}s (¿se descartó el comando por coalescing?)",
                TOOL_TIMEOUT.as_secs()
            ),
            Self::Died => write!(f, "viewer died"),
            Self::Unexpected(detail) => write!(f, "respuesta inesperada del viewer: {detail}"),
        }
    }
}

/// Error JSON-RPC tipado para la respuesta `error`.
struct RpcError {
    /// Código JSON-RPC (-32700 parse, -32601 método, -32602 params,
    /// -32600 request inválida).
    code: i64,
    /// Mensaje legible.
    message: String,
}

impl RpcError {
    /// Error con código y mensaje.
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Proceso viewer vivo: hijo + stdin piped + canal de respuestas que
/// alimenta el hilo lector de su stdout.
struct ViewerProcess {
    /// Proceso hijo (macOS: ventana real del motor).
    child: Child,
    /// Stdin del hijo (dueño exclusivo del servidor).
    stdin: ChildStdin,
    /// Respuestas `FromViewer` producidas por el hilo lector del stdout.
    responses: Receiver<FromViewer>,
}

impl ViewerProcess {
    /// Localiza y lanza el viewer con stdin/stdout piped y stderr heredado
    /// (los logs del viewer van al stderr del servidor, nunca al stdout).
    fn spawn() -> Result<Self, ToolError> {
        let path = viewer_path()?;
        eprintln!("[server] lanzando viewer: {}", path.display());
        let mut child = Command::new(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(ToolError::Spawn)?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ToolError::Spawn(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "sin stdin del viewer",
            ))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ToolError::Spawn(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "sin stdout del viewer",
            ))
        })?;
        let (tx, rx) = channel();
        // Hilo lector del stdout del hijo: SOLO reenvía por el canal. Muere
        // solo cuando el stdout llega a EOF (viewer muerto) o el receptor
        // se dropa.
        let reader_thread = std::thread::Builder::new()
            .name("ui-mcp-server-viewer-stdout".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_line_message::<FromViewer, _>(&mut reader) {
                        Ok(Some(message)) => {
                            if tx.send(message).is_err() {
                                return;
                            }
                        }
                        Ok(None) => {
                            eprintln!("[server] stdout del viewer cerrado (EOF)");
                            return;
                        }
                        Err(error) => {
                            eprintln!("[server] línea inválida del viewer descartada: {error}");
                        }
                    }
                }
            });
        if let Err(error) = reader_thread {
            // Sin hilo lector el viewer sería huérfano: se mata antes de
            // devolver el error (la próxima tool relanzará).
            let _ = child.kill();
            let _ = child.wait();
            return Err(ToolError::Spawn(io::Error::other(error)));
        }
        Ok(Self {
            child,
            stdin,
            responses: rx,
        })
    }

    /// Escribe un comando al viewer (una línea JSON + flush).
    fn send(&mut self, message: &ToViewer) -> Result<(), ToolError> {
        write_line_message(&mut self.stdin, message).map_err(ToolError::Write)
    }

    /// ¿El proceso hijo ya terminó?
    fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Espera la respuesta con ese `req`, descartando respuestas obsoletas
    /// de peticiones coalescidas. Tras timeout verifica si el viewer murió
    /// para reportar `viewer died` en vez de un timeout genérico.
    fn wait_ack(&mut self, req: u64) -> Result<FromViewer, ToolError> {
        let deadline = Instant::now() + TOOL_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.responses.recv_timeout(remaining) {
                Ok(message) if message.req() == req => return Ok(message),
                Ok(message) => {
                    // Respuesta de una petición coalescida/descartada: sin
                    // destinatario, se loguea y se ignora.
                    eprintln!(
                        "[server] respuesta obsoleta descartada (req={})",
                        message.req()
                    );
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    // El hilo lector terminó: el viewer murió.
                    self.log_death();
                    return Err(ToolError::Died);
                }
            }
        }
        if self.exited() {
            self.log_death();
            return Err(ToolError::Died);
        }
        Err(ToolError::Timeout)
    }

    /// Log del estado de salida al morir el viewer.
    fn log_death(&mut self) {
        match self.child.try_wait() {
            Ok(Some(status)) => eprintln!("[server] viewer murió: {status:?}"),
            Ok(None) => eprintln!("[server] viewer murió (sin estado de salida)"),
            Err(error) => eprintln!("[server] viewer murió (try_wait falló: {error})"),
        }
    }

    /// Mata el viewer y lo reapea (idempotente; no-op inofensivo si ya
    /// murió).
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Última línea de defensa contra fugas (H5): si un error ocurre tras el
/// spawn (`send`/`wait_ack` fallidos en `ensure_viewer`, viewer colgado en
/// timeout), el `ViewerProcess` se dropa sin gestión explícita y dejaría
/// zombie + hilo lector vivo + ventana huérfana por cada respawn fallido.
/// El Drop mata y reapea; en los caminos normales el viewer ya fue reapado
/// con [`ViewerProcess::kill`], así que aquí es un no-op seguro (kill/wait
/// sobre un proceso ya muerto).
impl Drop for ViewerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Localiza el binario del viewer: env `UI_MCP_VIEWER_PATH` (si está y
/// existe; si está y NO existe, error explícito) o hermano del exe actual.
fn viewer_path() -> Result<PathBuf, ToolError> {
    if let Ok(from_env) = env::var("UI_MCP_VIEWER_PATH") {
        let path = PathBuf::from(from_env);
        if path.exists() {
            return Ok(path);
        }
        return Err(ToolError::NoViewerBinary(path.display().to_string()));
    }
    let exe = env::current_exe().map_err(ToolError::Spawn)?;
    let Some(dir) = exe.parent() else {
        return Err(ToolError::NoViewerBinary(String::from(
            "<exe sin directorio>",
        )));
    };
    let sibling = dir.join(format!("ui-mcp-viewer{}", env::consts::EXE_SUFFIX));
    if sibling.exists() {
        Ok(sibling)
    } else {
        Err(ToolError::NoViewerBinary(sibling.display().to_string()))
    }
}

/// Estado del servidor: documento autoritativo + viewer vivo + contador de
/// reqs hacia el viewer. Mono-hilo (main).
struct ServerState {
    /// Copia autoritativa del documento (solo cambia tras `Applied`).
    doc: Document,
    /// Viewer vivo, si lo hay.
    viewer: Option<ViewerProcess>,
    /// Último `req` usado hacia el viewer.
    next_req: u64,
}

impl ServerState {
    /// Estado inicial: documento default (root columna `"root"`), sin
    /// viewer (spawn perezoso en la primera tool).
    fn new() -> Self {
        Self {
            doc: Document::default(),
            viewer: None,
            next_req: 0,
        }
    }

    /// Siguiente `req` de correlación con el viewer.
    fn next_req(&mut self) -> u64 {
        self.next_req += 1;
        self.next_req
    }

    /// Garantiza un viewer vivo; en respawn carga el documento vigente
    /// ANTES de volver (lazy respawn con estado, contrato de la misión).
    fn ensure_viewer(&mut self) -> Result<(), ToolError> {
        let needs_spawn = match self.viewer.as_mut() {
            Some(viewer) => viewer.exited(),
            None => true,
        };
        if !needs_spawn {
            return Ok(());
        }
        if let Some(mut old) = self.viewer.take() {
            old.kill();
        }
        let mut fresh = ViewerProcess::spawn()?;
        // Los paths de error de abajo (`send` falla, `wait_ack` Timeout/
        // Died, o `FromViewer::Error`) retornan SIN gestión explícita a
        // propósito: el Drop de `ViewerProcess` mata y reapéa al hijo (H5),
        // sin zombie ni ventana huérfana acumulada por respawn fallido.
        let req = self.next_req();
        let doc = self.doc.clone();
        fresh.send(&ToViewer::LoadDoc {
            req,
            doc: Box::new(doc),
        })?;
        match fresh.wait_ack(req)? {
            FromViewer::Applied {
                revision, widgets, ..
            } => {
                eprintln!(
                    "[server] viewer listo con el documento vigente (revision={revision}, widgets={widgets})"
                );
            }
            FromViewer::Error { error, .. } => {
                return Err(ToolError::Unexpected(error.to_string()));
            }
            other => {
                return Err(ToolError::Unexpected(format!("{other:?}")));
            }
        }
        self.viewer = Some(fresh);
        Ok(())
    }

    /// Ataja (`req`, envío, ack) con el viewer vivo.
    ///
    /// El viewer cierra sus pipes un instante antes de que `try_wait` lo dé por
    /// terminado (se nota en Windows). Por eso, si murió se descarta acá mismo,
    /// y si el pipe ya estaba cerrado al escribir se relanza y se reintenta una
    /// vez: ese comando no llegó a procesarse.
    fn roundtrip(&mut self, make: impl Fn(u64) -> ToViewer) -> Result<FromViewer, ToolError> {
        let mut retried = false;
        loop {
            self.ensure_viewer()?;
            let req = self.next_req();
            let command = make(req);
            let viewer = self.viewer.as_mut().ok_or(ToolError::Died)?;
            let result = viewer.send(&command).and_then(|()| viewer.wait_ack(req));
            let closed = matches!(
                &result,
                Err(ToolError::Write(error)) if error.kind() == io::ErrorKind::BrokenPipe
            );
            if closed || matches!(result, Err(ToolError::Died)) {
                // `Drop` lo mata y lo reapea.
                self.viewer = None;
            }
            if !closed {
                return result;
            }
            // Apagar un viewer que ya no está es un éxito, no un relanzamiento.
            if retried || matches!(command, ToViewer::Shutdown { .. }) {
                return Err(ToolError::Died);
            }
            retried = true;
        }
    }
}

/// `load_doc`: valida, envía el documento completo, espera ack y SOLO
/// entonces lo vuelve autoritativo. Texto del resultado = resumen JSON.
fn tool_load_doc(state: &mut ServerState, doc: Document) -> Result<Value, String> {
    doc.validate().map_err(|error| error.to_string())?;
    let response = state
        .roundtrip(|req| ToViewer::LoadDoc {
            req,
            doc: Box::new(doc.clone()),
        })
        .map_err(|error| error.to_string())?;
    match response {
        FromViewer::Applied {
            revision, widgets, ..
        } => {
            state.doc = doc;
            Ok(json!({
                "applied": true,
                "revision": revision,
                "widgets": widgets,
            }))
        }
        FromViewer::Error { error, .. } => Err(format!("el visor rechazó el documento: {error}")),
        other => Err(format!("{other:?}")),
    }
}

/// `apply_mutation`: aplica sobre un CLON del documento autoritativo,
/// valida, manda el documento completo y espera ack; solo tras `Applied`
/// promueve el candidato a autoritativo.
fn tool_apply_mutation(state: &mut ServerState, mutation: Mutation) -> Result<Value, String> {
    let mut candidate = state.doc.clone();
    candidate
        .apply_mutation(&mutation)
        .map_err(|error| error.to_string())?;
    candidate
        .validate()
        .map_err(|error| format!("el documento quedó inválido: {error}"))?;
    let response = state
        .roundtrip(|req| ToViewer::LoadDoc {
            req,
            doc: Box::new(candidate.clone()),
        })
        .map_err(|error| error.to_string())?;
    match response {
        FromViewer::Applied {
            revision, widgets, ..
        } => {
            state.doc = candidate;
            Ok(json!({
                "applied": true,
                "revision": revision,
                "widgets": widgets,
            }))
        }
        FromViewer::Error { error, .. } => Err(format!("el visor rechazó el documento: {error}")),
        other => Err(format!("{other:?}")),
    }
}

/// `get_snapshot`: pide el snapshot del viewer y devuelve el JSON completo
/// (revision + tree + scene); el contenido viaja como texto JSON compacto.
fn tool_get_snapshot(state: &mut ServerState) -> Result<Value, String> {
    let response = state
        // Las variantes struct NO son funciones constructoras (E0533): la
        // clausura recibe el req asignado por el roundtrip.
        .roundtrip(|req| ToViewer::Snapshot { req })
        .map_err(|error| error.to_string())?;
    match response {
        FromViewer::Snapshot {
            revision,
            tree,
            scene,
            ..
        } => Ok(json!({
            "revision": revision,
            "tree": tree,
            "scene": scene,
        })),
        FromViewer::Error { error, .. } => Err(error.to_string()),
        other => Err(format!("{other:?}")),
    }
}

/// `shutdown_viewer`: manda `Shutdown`, espera el ack (o la muerte del
/// proceso, que también es un apagado exitoso) y responde; el servidor
/// SIGUE vivo. Si el viewer no estaba corriendo, responde sin hacer nada.
fn tool_shutdown_viewer(state: &mut ServerState) -> Result<Value, String> {
    if state.viewer.is_none() {
        return Ok(json!({ "shutdown": true, "was_running": false }));
    }
    match state.roundtrip(|req| ToViewer::Shutdown { req }) {
        Ok(FromViewer::Applied { .. }) => {
            // Ack recibido: el viewer hará exit(0) por su cuenta (su hilo
            // escritor envía la orden de salida tras flushear el ack).
            // CARRERA (H6): entre el ack y el exit(0) hay unos ms; una
            // tool encadenada inmediata vería `exited() == false` y
            // escribiría a un proceso muriendo (timeout falso de 10s).
            // Esperamos la salida con try_wait hasta 2s — mismo patrón de
            // gracia que `shutdown_viewer_and_exit`.
            let Some(viewer) = state.viewer.as_mut() else {
                eprintln!("[server] viewer desapareció tras el ack");
                return Ok(json!({ "shutdown": true, "was_running": true }));
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match viewer.child.try_wait() {
                    Ok(Some(_status)) => {
                        eprintln!("[server] viewer apagado tras el ack");
                        break;
                    }
                    Ok(None) if Instant::now() >= deadline => {
                        eprintln!("[server] el viewer no salió 2s tras el ack: kill");
                        viewer.kill();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(error) => {
                        eprintln!("[server] try_wait falló ({error}): kill");
                        viewer.kill();
                        break;
                    }
                }
            }
        }
        Ok(other) => {
            return Err(format!("respuesta inesperada al apagar: {other:?}"));
        }
        // Morir por el Shutdown es un apagado EXITOSO igualmente.
        Err(ToolError::Died) => {
            eprintln!("[server] el viewer murió durante el apagado (éxito)");
        }
        Err(other) => return Err(other.to_string()),
    }
    // El proceso muerto se deja en su sitio: ensure_viewer lo reapea y
    // relanza en la próxima tool (el servidor sigue vivo).
    Ok(json!({ "shutdown": true, "was_running": true }))
}

/// Esquema de la lista de tools (JSON Schema manual, sin dependencias).
fn tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "load_doc",
                "description": "Reemplaza COMPLETO el documento de UI del visor (ventana real del motor). Document: {title?: string, background?: [r,g,b,a] 0..1, root: Node}. Node: {key: string única, kind: \"Column\"|\"Row\"|\"Text\"|\"Rect\", style: StyleSpec, paint: PaintSpec, children: [Node]}. StyleSpec: {width?, height?, min_width?, min_height?: {\"Auto\"|{\"Px\":number}|{\"Percent\":fracción 0..1}}, flex_grow?, flex_shrink?, flex_basis?, direction?: \"Row\"|\"Column\", justify?: \"Start\"|\"Center\"|\"End\"|\"SpaceBetween\", align_items?: \"Start\"|\"Center\"|\"End\"|\"Stretch\", gap?: px, padding?, margin?: [left,top,right,bottom], scrollable?: bool}. PaintSpec: \"None\"|\"Texture\"|\"Canvas\"|{\"Solid\":{\"color\":[r,g,b,a],\"corner_radius\"?:px}}|{\"Text\":{\"text\":string,\"font_size\"?(14),\"color\"?(blanco),\"family\"?,\"weight\"?}}. Textura/Canvas se aceptan pero v1 se dibujan invisibles.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "doc": { "type": "object", "description": "Documento declarativo completo (ver description de la tool)" }
                    },
                    "required": ["doc"]
                }
            },
            {
                "name": "apply_mutation",
                "description": "Aplica UNA mutación puntual sobre el documento vigente y lo reenvía completo al visor. Mutación (wire, etiquetada con type): {\"type\":\"set_text\",\"node\":key,\"text\":string} | {\"type\":\"set_color\",\"node\":key,\"color\":[r,g,b,a]} | {\"type\":\"set_style\",\"node\":key,\"style\":StyleSpec} | {\"type\":\"insert\",\"parent\":key,\"index\":number|null,\"node\":Node} | {\"type\":\"remove\",\"node\":key} | {\"type\":\"clear\"}. La clave debe existir (salvo insert); remove de la raíz y claves duplicadas fallan.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "mutation": { "type": "object", "description": "Mutación etiquetada por type (ver description de la tool)" }
                    },
                    "required": ["mutation"]
                }
            },
            {
                "name": "get_snapshot",
                "description": "Inspecciona el estado REAL del visor: {revision, tree: [{ordinal, parent, paint, style, rect:[x,y,w,h], scroll}], scene: {rects:[{pos,size,corner_radius,color,clip}], text_spans:[{origin,font_size,color,glyphs,clip}]}}. Las claves del documento NO viajan en el árbol (el motor usa ids generacionales): usa ordinales DFS y el rect para ubicar nodos.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "shutdown_viewer",
                "description": "Apaga la ventana del visor (ack + exit(0)). El servidor sigue vivo: la siguiente tool relanzará el viewer con el documento vigente.",
                "inputSchema": { "type": "object", "properties": {} }
            }
        ]
    })
}

/// Ejecuta `tools/call`. Falla con [`RpcError`] para params inválidos
/// (-32602) y con texto de error para fallos de ejecución (isError: true).
fn handle_tools_call(state: &mut ServerState, params: Option<&Value>) -> Result<Value, RpcError> {
    let params = params
        .ok_or_else(|| RpcError::new(-32602, "tools/call requiere params {name, arguments}"))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::new(-32602, "tools/call requiere params.name (string)"))?;
    let arguments = params.get("arguments");
    match name {
        "load_doc" => {
            let doc_value = arguments
                .and_then(|args| args.get("doc"))
                .ok_or_else(|| RpcError::new(-32602, "load_doc requiere arguments.doc (object)"))?;
            let doc: Document = serde_json::from_value(doc_value.clone()).map_err(|error| {
                RpcError::new(
                    -32602,
                    format!("arguments.doc no es un Document válido: {error}"),
                )
            })?;
            tool_result(tool_load_doc(state, doc))
        }
        "apply_mutation" => {
            let mutation_value =
                arguments
                    .and_then(|args| args.get("mutation"))
                    .ok_or_else(|| {
                        RpcError::new(
                            -32602,
                            "apply_mutation requiere arguments.mutation (object)",
                        )
                    })?;
            let mutation: Mutation =
                serde_json::from_value(mutation_value.clone()).map_err(|error| {
                    RpcError::new(
                        -32602,
                        format!("arguments.mutation no es una Mutation válida: {error}"),
                    )
                })?;
            tool_result(tool_apply_mutation(state, mutation))
        }
        "get_snapshot" => tool_result(tool_get_snapshot(state)),
        "shutdown_viewer" => tool_result(tool_shutdown_viewer(state)),
        unknown => Err(RpcError::new(
            -32602,
            format!(
                "tool desconocida: {unknown}; válidas: load_doc, apply_mutation, get_snapshot, shutdown_viewer"
            ),
        )),
    }
}

/// Envuelve el resultado de una tool en el formato MCP `content`/`isError`:
/// éxito → `isError: false` con el JSON del resultado como texto; fallo →
/// `isError: true` con el mensaje como texto.
fn tool_result(outcome: Result<Value, String>) -> Result<Value, RpcError> {
    let is_error = outcome.is_err();
    let text = match outcome {
        Ok(value) => serde_json::to_string(&value)
            .map_err(|error| RpcError::new(-32603, format!("falló la serialización: {error}")))?,
        Err(message) => message,
    };
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    }))
}

/// Escribe una respuesta JSON-RPC por stdout (una línea + flush). Un fallo
/// de stdout es fatal (el protocolo queda inservible).
fn write_stdout(value: &Value) {
    let line = match serde_json::to_string(value) {
        Ok(line) => line,
        Err(error) => {
            eprintln!("[server] serialización de respuesta falló: {error}");
            std::process::exit(1);
        }
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if let Err(error) = out
        .write_all(line.as_bytes())
        .and_then(|()| out.write_all(b"\n").and_then(|()| out.flush()))
    {
        eprintln!("[server] stdout roto: {error}");
        std::process::exit(1);
    }
}

/// Respuesta `result`.
fn respond(id: &Value, result: &Value) {
    write_stdout(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    }));
}

/// Respuesta `error` tipada.
fn respond_error(id: &Value, code: i64, message: &str) {
    write_stdout(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    }));
}

/// Despacha UNA línea JSON-RPC sobre el estado del servidor.
fn handle_line(state: &mut ServerState, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let message: Value = match serde_json::from_str(trimmed) {
        Ok(message) => message,
        Err(error) => {
            respond_error(&Value::Null, -32700, &format!("JSON inválido: {error}"));
            return;
        }
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // Sin method: si trae id es una petición malformada (-32600); si no,
        // ruido (p. ej. una respuesta) que se ignora con log.
        match message.get("id") {
            Some(id) => respond_error(id, -32600, "petición sin method"),
            None => eprintln!("[server] línea sin method ni id ignorada"),
        }
        return;
    };
    let id = message.get("id").cloned(); // None = notification
    let params = message.get("params").cloned();
    match method {
        "initialize" => {
            let requested = params
                .as_ref()
                .and_then(|params| params.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION);
            let negotiated = if SUPPORTED_VERSIONS.contains(&requested) {
                requested
            } else {
                PROTOCOL_VERSION
            };
            eprintln!("[server] initialize: pedida={requested:?}, respondida={negotiated:?}");
            let result = json!({
                "protocolVersion": negotiated,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "ui-mcp", "version": "0.1.0" },
            });
            if let Some(id) = &id {
                respond(id, &result);
            } else {
                eprintln!("[server] initialize sin id: no hay respuesta que dar");
            }
        }
        // Handshake legacy: la notificación del cliente NO lleva respuesta.
        "notifications/initialized" => {
            eprintln!("[server] cliente confirmó inicialización");
        }
        "tools/list" => {
            let result = tools_list();
            if let Some(id) = &id {
                respond(id, &result);
            } else {
                eprintln!("[server] tools/list sin id: no hay respuesta que dar");
            }
        }
        "tools/call" => {
            let Some(id) = id else {
                eprintln!("[server] tools/call como notificación: ignorada");
                return;
            };
            match handle_tools_call(state, params.as_ref()) {
                Ok(result) => respond(&id, &result),
                Err(rpc) => respond_error(&id, rpc.code, &rpc.message),
            }
        }
        "ping" => {
            if let Some(id) = &id {
                respond(id, &json!({}));
            }
        }
        unknown => {
            if let Some(id) = &id {
                respond_error(id, -32601, &format!("método desconocido: {unknown}"));
            } else {
                eprintln!("[server] notificación desconocida ignorada: {unknown}");
            }
        }
    }
}

/// EOF en nuestro stdin: Shutdown al viewer, gracia de 3 s, kill si sigue
/// vivo, salida 0.
fn shutdown_viewer_and_exit(state: &mut ServerState) -> ! {
    eprintln!("[server] stdin EOF: apagando el viewer");
    if let Some(mut viewer) = state.viewer.take() {
        let req = state.next_req();
        if viewer.send(&ToViewer::Shutdown { req }).is_ok() {
            let deadline = Instant::now() + SHUTDOWN_GRACE;
            loop {
                match viewer.child.try_wait() {
                    Ok(Some(_status)) => {
                        eprintln!("[server] viewer apagado limpio");
                        break;
                    }
                    Ok(None) if Instant::now() >= deadline => {
                        eprintln!("[server] el viewer no salió en 3s: kill");
                        viewer.kill();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(error) => {
                        eprintln!("[server] try_wait falló ({error}): kill");
                        viewer.kill();
                        break;
                    }
                }
            }
        } else {
            eprintln!("[server] no se pudo enviar Shutdown: kill directo");
            viewer.kill();
        }
    }
    eprintln!("[server] saliendo");
    std::process::exit(0);
}

fn main() {
    eprintln!(
        "[server] ui-mcp-server iniciando (protocolo MCP {PROTOCOL_VERSION}, implementación manual sobre stdio)"
    );
    let mut state = ServerState::new();
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF del cliente MCP
            Ok(_) => handle_line(&mut state, &line),
            Err(error) => {
                eprintln!("[server] error leyendo stdin: {error}");
                std::process::exit(1);
            }
        }
    }
    shutdown_viewer_and_exit(&mut state);
}
