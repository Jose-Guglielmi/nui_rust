//! E2E server↔stub-viewer SIN ventana (`tests/server_e2e.rs`).
//!
//! Ejercita el binario REAL `ui-mcp-server` (compilado por cargo como
//! dependencia del test vía `CARGO_BIN_EXE_ui-mcp-server`) hablando
//! JSON-RPC 2.0 por pipes contra un stub del visor
//! (`examples/stub_viewer.rs`, compilado on-demand sin tocar el
//! `Cargo.toml`) que implementa el protocolo línea-JSON sin motor ni
//! ventana. Cobertura:
//!
//! 1. Happy path completo: `initialize` (negociación de versión,
//!    capabilities, serverInfo) → `notifications/initialized` → `ping` →
//!    `tools/list` (4 tools con inputSchema) → `tools/call load_doc` con un
//!    `Document` construido con `ui_mcp::doc` → `get_snapshot` →
//!    `apply_mutation` (set_text) → `shutdown_viewer` → EOF de stdin →
//!    exit 0 del servidor.
//! 2. Respawn: el stub muere SIN ack a mitad de sesión
//!    (`STUB_DIE_ON_TITLE`); la siguiente tool relanza el viewer y lo
//!    resincroniza con el documento AUTORITATIVO vigente (no el que
//!    falló).
//! 3. Muerte inmediata al arranque (`STUB_DIE=1`): las tools fallan con
//!    `isError` y el servidor sigue vivo hasta el EOF.
//! 4. Timeout: un stub mudo (`STUB_SILENT=1`) produce `isError` tras el
//!    timeout del servidor (~10 s).
//! 5. Errores JSON-RPC sin viewer (códigos -32700/-32601/-32602) y
//!    `shutdown_viewer` sin viewer (`was_running: false`, sin abrir
//!    proceso).
//!
//! Todos los procesos se cierran SIEMPRE: cada `Session` cierra stdin,
//! espera la salida con gracia y mata+reapéa en el `Drop` aunque el test
//! entre en pánico.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use ui_mcp::doc::{Dimension, Document, Node, NodeKind};

/// Timeout por petición JSON-RPC en los escenarios normales (holgado: el
/// propio servidor tiene timeouts internos de 10 s que acotan cada llamada).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout para la petición que DEBE esperar el timeout interno del
/// servidor (~10 s) más margen de scheduling.
const SLOW_REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

/// Sesión contra un `ui-mcp-server` real: pipes JSON-RPC + captura de su
/// stderr para diagnóstico, con cierre garantizado en `Drop`.
struct Session {
    /// Proceso servidor (el bin real del crate).
    child: Child,
    /// Stdin del servidor (Some hasta el EOF explícito de [`Session::finish`]).
    stdin: Option<ChildStdin>,
    /// Líneas JSON de su stdout, producidas por el hilo lector.
    responses: Receiver<Result<Value, String>>,
    /// Líneas de su stderr (logs `[server]`/`[stub]`) para mensajes de fallo.
    stderr: Arc<Mutex<Vec<String>>>,
}

impl Session {
    /// Lanza el servidor con `UI_MCP_VIEWER_PATH` apuntando al stub y env
    /// extra (modos STUB_*) heredada al visor.
    fn spawn(extra_env: &[(&str, &str)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ui-mcp-server"));
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("UI_MCP_VIEWER_PATH", stub_path());
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn ui-mcp-server");
        let stdin = child.stdin.take().expect("stdin del server");
        let stdout = child.stdout.take().expect("stdout del server");
        let stderr = child.stderr.take().expect("stderr del server");

        let stderr_log = Arc::new(Mutex::new(Vec::new()));
        {
            let log = Arc::clone(&stderr_log);
            // Detached: termina solo en el EOF del stderr del proceso.
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut guard) = log.lock() {
                        guard.push(line);
                    }
                }
            });
        }

        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        let parsed = serde_json::from_str::<Value>(&line)
                            .map_err(|error| format!("línea no-JSON del server: {error}: {line}"));
                        if tx.send(parsed).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ =
                            tx.send(Err(format!("lectura del stdout del server falló: {error}")));
                        return;
                    }
                }
            }
            // EOF: el server cerró su stdout (normal al terminar).
        });

        Self {
            child,
            stdin: Some(stdin),
            responses: rx,
            stderr: stderr_log,
        }
    }

    /// Volcado del stderr capturado para incluir en los mensajes de fallo.
    fn stderr_dump(&self) -> String {
        self.stderr
            .lock()
            .map(|log| log.join("\n"))
            .unwrap_or_default()
    }

    /// Petición JSON-RPC con el timeout normal.
    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.request_timeout(id, method, params, REQUEST_TIMEOUT)
    }

    /// Escribe la petición y espera la respuesta con ESE id (una sola
    /// petición en vuelo; cualquier otra línea es un fallo del protocolo).
    /// Pánico con el stderr capturado si no llega dentro del timeout.
    fn request_timeout(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Value {
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&message).expect("petición serializable");
        line.push('\n');
        {
            let stdin = self.stdin.as_mut().expect("stdin del server aún vivo");
            stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.flush())
                .expect("escribir al stdin del server");
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!(
                    "sin respuesta a {method} (id={id}) en {timeout:?}; stderr del server:\n{}",
                    self.stderr_dump()
                );
            }
            match self.responses.recv_timeout(remaining) {
                Ok(Ok(message)) => {
                    let expected = json!(id);
                    if message.get("id") == Some(&expected) {
                        return message;
                    }
                    // Mensaje con otro id (fuera de orden o tardío): se
                    // descarta y se SIGUE esperando la respuesta esperada
                    // hasta el deadline (el server es secuencial hoy, pero
                    // el helper no debe paniquear por ruido fuera de orden).
                    continue;
                }
                Ok(Err(error)) => panic!(
                    "stdout del server dañado tras {method}: {error}\nstderr:\n{}",
                    self.stderr_dump()
                ),
                Err(RecvTimeoutError::Timeout) => panic!(
                    "sin respuesta a {method} (id={id}) en {timeout:?}; stderr del server:\n{}",
                    self.stderr_dump()
                ),
                Err(RecvTimeoutError::Disconnected) => panic!(
                    "el server cerró su stdout sin responder {method} (id={id}); stderr:\n{}",
                    self.stderr_dump()
                ),
            }
        }
    }

    /// Notificación JSON-RPC (sin id, sin respuesta esperada).
    fn notify(&mut self, method: &str, params: Value) {
        let message = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&message).expect("notificación serializable");
        line.push('\n');
        let stdin = self.stdin.as_mut().expect("stdin del server aún vivo");
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .expect("escribir notificación al server");
    }

    /// `tools/call` crudo: devuelve `(isError, texto del primer content)`.
    fn call_tool(&mut self, id: u64, name: &str, arguments: Value) -> (bool, String) {
        let response = self.request(
            id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let result = response
            .get("result")
            .unwrap_or_else(|| panic!("tools/call {name} sin result: {response}"));
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| panic!("tools/call {name} sin isError: {response}"));
        let text = result
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("tools/call {name} sin content[0].text: {response}"))
            .to_string();
        (is_error, text)
    }

    /// `tools/call` esperando ÉXITO: devuelve el texto parseado como JSON.
    fn call_tool_ok(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        let (is_error, text) = self.call_tool(id, name, arguments);
        assert!(!is_error, "tool {name} falló con isError: {text}");
        serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("resultado de {name} no es JSON: {error}: {text}"))
    }

    /// Cierra el stdin del server (EOF) y espera su salida con gracia.
    /// Devuelve el código de salida (el test verifica que sea 0).
    fn finish(mut self) -> i32 {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.code().unwrap_or(-1),
                Ok(None) if Instant::now() >= deadline => panic!(
                    "el server no salió tras EOF de stdin; stderr:\n{}",
                    self.stderr_dump()
                ),
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(error) => panic!("try_wait del server falló: {error}"),
            }
        }
    }
}

/// Última línea de defensa: aunque el test entre en pánico, el server se
/// cierra (stdin EOF → gracia → kill+wait) sin huérfanos.
impl Drop for Session {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() >= deadline => break,
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Compila (una sola vez por binario de test) el ejemplo `stub_viewer` y
/// devuelve la ruta real de su ejecutable. La ruta se extrae de
/// `--message-format=json` para respetar `CARGO_TARGET_DIR` personalizado;
/// fallback a la convención `target/debug/examples` del workspace.
fn stub_path() -> &'static PathBuf {
    static STUB: OnceLock<PathBuf> = OnceLock::new();
    STUB.get_or_init(|| {
        let cargo = option_env!("CARGO").unwrap_or("cargo");
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let output = Command::new(cargo)
            .arg("build")
            .arg("--manifest-path")
            .arg(&manifest)
            .arg("--example")
            .arg("stub_viewer")
            // Sin red y sin tocar el lockfile desde el test.
            .arg("--offline")
            .arg("--locked")
            .arg("--message-format=json")
            .arg("--color=never")
            .output()
            .expect("ejecutar cargo para compilar el ejemplo stub_viewer");
        if !output.status.success() {
            panic!(
                "cargo build --example stub_viewer falló ({:?}); stderr:\n{}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value.get("reason").and_then(Value::as_str) == Some("compiler-artifact")
                && value["target"]["name"] == "stub_viewer"
                && let Some(executable) = value.get("executable").and_then(Value::as_str)
            {
                return PathBuf::from(executable);
            }
        }
        let fallback =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/examples/stub_viewer");
        if fallback.exists() {
            return fallback;
        }
        panic!(
            "no pude localizar el ejecutable del ejemplo stub_viewer; stdout de cargo:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
    })
}

/// Documento visible pequeño: root columna con padding y una fila header
/// (texto `"title"` + rect badge). 4 widgets: root, header, title, badge.
fn demo_doc(title: &str, header_text: &str) -> Document {
    let mut root = Node::container("root", NodeKind::Column);
    root.style.padding = Some([16.0, 16.0, 16.0, 16.0]);
    let mut header = Node::container("header", NodeKind::Row);
    header.style.height = Some(Dimension::Px(48.0));
    header.style.gap = Some(8.0);
    header.children.push(Node::text("title", header_text));
    header
        .children
        .push(Node::rect("badge", [1.0, 0.2, 0.2, 1.0], Some(6.0)));
    root.children.push(header);
    Document {
        title: Some(title.to_string()),
        background: Some([0.08, 0.08, 0.12, 1.0]),
        root,
    }
}

/// Cantidad de nodos del documento (raíz incluida): coincide con el
/// `widgets` que el servidor reporta tras el `Applied` del visor.
fn widget_count(node: &Node) -> usize {
    1 + node.children.iter().map(widget_count).sum::<usize>()
}

/// Handshake mínimo: initialize + notifications/initialized.
fn handshake(session: &mut Session) {
    let init = session.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "server_e2e", "version": "0.0.0" },
        }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    session.notify("notifications/initialized", json!({}));
}

/// 1) Happy path completo server↔stub: initialize → tools/list →
///    load_doc → get_snapshot → apply_mutation → shutdown_viewer → EOF →
///    exit 0. Sin ventana en ningún momento.
#[test]
fn e2e_happy_path_hasta_shutdown_y_eof_exit0() {
    let mut session = Session::spawn(&[]);

    let init = session.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "server_e2e", "version": "0.0.0" },
        }),
    );
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert!(
        result["capabilities"]["tools"].is_object(),
        "capabilities.tools presente: {result}"
    );
    assert_eq!(result["serverInfo"]["name"], "ui-mcp");

    session.notify("notifications/initialized", json!({}));

    let pong = session.request(2, "ping", json!({}));
    assert_eq!(pong["result"], json!({}));

    let list = session.request(3, "tools/list", json!({}));
    let tools = list["result"]["tools"]
        .as_array()
        .expect("tools/list devuelve array");
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "load_doc",
            "apply_mutation",
            "get_snapshot",
            "shutdown_viewer"
        ],
        "las 4 tools del contrato"
    );
    for tool in tools {
        assert!(
            tool["inputSchema"].is_object(),
            "tool sin inputSchema: {tool}"
        );
    }

    // load_doc con un Document real construido con ui_mcp::doc.
    let doc = demo_doc("Panel E2E", "Panel MCP");
    let doc_value = serde_json::to_value(&doc).expect("Document → JSON");
    let applied = session.call_tool_ok(4, "load_doc", json!({ "doc": doc_value }));
    assert_eq!(applied["applied"], true);
    assert_eq!(
        applied["widgets"].as_u64(),
        Some(widget_count(&doc.root) as u64),
        "widgets = nodos del documento"
    );
    assert!(applied["revision"].is_u64());

    let snapshot = session.call_tool_ok(5, "get_snapshot", json!({}));
    assert!(snapshot["revision"].is_u64());
    let tree = snapshot["tree"].as_array().expect("tree del snapshot");
    assert!(!tree.is_empty(), "árbol no vacío: {snapshot}");
    assert!(snapshot["scene"].is_object());
    assert_eq!(
        snapshot["scene"]["doc_title"], "Panel E2E",
        "el visor tiene cargado el doc del servidor"
    );
    assert_eq!(snapshot["scene"]["title_text"], "Panel MCP");

    // apply_mutation set_text sobre el nodo "title" y verificación por
    // snapshot: la mutación se promovió a autoritativa Y llegó al visor.
    let mutation = json!({ "type": "set_text", "node": "title", "text": "Mutado" });
    let applied = session.call_tool_ok(6, "apply_mutation", json!({ "mutation": mutation }));
    assert_eq!(applied["applied"], true);

    let snapshot = session.call_tool_ok(7, "get_snapshot", json!({}));
    assert_eq!(
        snapshot["scene"]["title_text"], "Mutado",
        "la mutación llegó al visor vía load_doc completo"
    );

    // shutdown_viewer: ack del stub + exit(0) del hijo; el server SIGUE vivo.
    let shutdown = session.call_tool_ok(8, "shutdown_viewer", json!({}));
    assert_eq!(shutdown["shutdown"], true);
    assert_eq!(shutdown["was_running"], true);
    let pong = session.request(9, "ping", json!({}));
    assert_eq!(pong["result"], json!({}));

    // EOF de nuestro stdin → Shutdown/kill al viewer y exit 0.
    let code = session.finish();
    assert_eq!(code, 0, "el server sale 0 tras cerrar su stdin");
}

/// 2) Respawn: el stub muere SIN ack a mitad de sesión (load_doc con el
///    título marcador de STUB_DIE_ON_TITLE). La tool devuelve isError
///    ("viewer died"), NO se promueve el doc marcador, y la SIGUIENTE tool
///    relanza el viewer resincronizado con el doc autoritativo vigente.
#[test]
fn e2e_muerte_a_mitad_respawn_resincroniza_doc_vigente() {
    let mut session = Session::spawn(&[("STUB_DIE_ON_TITLE", "muérete")]);
    handshake(&mut session);

    // Doc A normal: spawn del stub A + carga autoritativa.
    let doc_a = demo_doc("v1", "hola");
    let doc_a_value = serde_json::to_value(&doc_a).expect("doc A");
    let applied = session.call_tool_ok(2, "load_doc", json!({ "doc": doc_a_value }));
    assert_eq!(applied["applied"], true);
    let snapshot = session.call_tool_ok(3, "get_snapshot", json!({}));
    assert_eq!(snapshot["scene"]["doc_title"], "v1");

    // Doc B marcador: el stub muere SIN ack → isError "viewer died".
    let doc_b = demo_doc("muérete", "adiós");
    let doc_b_value = serde_json::to_value(&doc_b).expect("doc B");
    let (is_error, text) = session.call_tool(4, "load_doc", json!({ "doc": doc_b_value }));
    assert!(
        is_error,
        "el load_doc cuya carga mató al viewer debe fallar: {text}"
    );
    assert!(
        text.contains("viewer died"),
        "mensaje esperaba 'viewer died': {text}"
    );

    // La siguiente tool relanza el viewer: resincroniza con el doc
    // AUTORITATIVO (A), no con el marcador que nunca llegó a aplicarse.
    let snapshot = session.call_tool_ok(5, "get_snapshot", json!({}));
    assert_eq!(
        snapshot["scene"]["doc_title"], "v1",
        "respawn carga el doc vigente, no el marcador fallido"
    );

    // El stub re-nacido queda sano: carga doc C y lo sirve.
    let doc_c = demo_doc("v3", "tercero");
    let doc_c_value = serde_json::to_value(&doc_c).expect("doc C");
    let applied = session.call_tool_ok(6, "load_doc", json!({ "doc": doc_c_value }));
    assert_eq!(applied["applied"], true);
    let snapshot = session.call_tool_ok(7, "get_snapshot", json!({}));
    assert_eq!(snapshot["scene"]["doc_title"], "v3");

    let code = session.finish();
    assert_eq!(code, 0);
}

/// 3) Muerte inmediata al arranque (STUB_DIE=1): spawn OK pero el hijo
///    muere enseguida; las tools devuelven isError y el server sigue vivo
///    hasta el EOF (exit 0 sin colgarse).
#[test]
fn e2e_stub_muere_al_arranque_tools_fallan_server_sigue() {
    let mut session = Session::spawn(&[("STUB_DIE", "1")]);
    handshake(&mut session);

    let doc = demo_doc("x", "y");
    let doc_value = serde_json::to_value(&doc).expect("doc");
    let (is_error, _text) = session.call_tool(2, "load_doc", json!({ "doc": doc_value }));
    assert!(is_error, "sin viewer vivo la tool debe devolver isError");
    let (is_error, _text) = session.call_tool(3, "get_snapshot", json!({}));
    assert!(is_error, "el respawn también muere: isError esperado");

    let code = session.finish();
    assert_eq!(code, 0, "aun con viewer muerto el server sale 0 al EOF");
}

/// 4) Timeout: stub mudo (STUB_SILENT=1, lee y NUNCA responde). La tool
///    devuelve isError tras el timeout interno del servidor (~10 s) y el
///    servidor sigue operable; al EOF aplica la gracia de 3 s y sale 0.
#[test]
fn e2e_stub_silencioso_is_error_tras_timeout_del_server() {
    let mut session = Session::spawn(&[("STUB_SILENT", "1")]);
    handshake(&mut session);

    let doc = demo_doc("slow", "lento");
    let doc_value = serde_json::to_value(&doc).expect("doc");
    let started = Instant::now();
    let response = session.request_timeout(
        2,
        "tools/call",
        json!({ "name": "load_doc", "arguments": { "doc": doc_value } }),
        SLOW_REQUEST_TIMEOUT,
    );
    let elapsed = started.elapsed();
    assert_eq!(
        response["result"]["isError"], true,
        "stub mudo debe producir isError: {response}"
    );
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("no respondió"),
        "mensaje de timeout esperado, obtuve: {text}"
    );
    assert!(
        elapsed >= Duration::from_secs(9),
        "el server esperó su timeout de ~10s; transcurrido {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "timeout desbocado: {elapsed:?}"
    );

    let code = session.finish();
    assert_eq!(code, 0, "gracia de shutdown (3s) + kill → exit 0");
}

/// 5) Errores JSON-RPC y shutdown_viewer SIN viewer (sin abrir proceso):
///    códigos -32700/-32601/-32602, `was_running: false`, y negociación de
///    versión desconocida → default.
#[test]
fn e2e_errores_json_rpc_y_shutdown_sin_viewer() {
    let mut session = Session::spawn(&[]);
    handshake(&mut session);

    // shutdown_viewer sin viewer: éxito inmediato, SIN lanzar visor.
    let shutdown = session.call_tool_ok(2, "shutdown_viewer", json!({}));
    assert_eq!(shutdown["shutdown"], true);
    assert_eq!(shutdown["was_running"], false);

    // Tool desconocida → -32602.
    let response = session.request(3, "tools/call", json!({ "name": "no_existe" }));
    assert_eq!(response["error"]["code"], -32602);

    // load_doc sin arguments.doc → -32602.
    let response = session.request(4, "tools/call", json!({ "name": "load_doc" }));
    assert_eq!(response["error"]["code"], -32602);

    // apply_mutation con mutation malformada → -32602.
    let response = session.request(
        5,
        "tools/call",
        json!({
            "name": "apply_mutation",
            "arguments": { "mutation": { "type": "set_text" } },
        }),
    );
    assert_eq!(response["error"]["code"], -32602);

    // Método desconocido con id → -32601.
    let response = session.request(6, "metodo/inexistente", json!({}));
    assert_eq!(response["error"]["code"], -32601);

    // Línea no-JSON → -32700 con id null.
    {
        let stdin = session.stdin.as_mut().expect("stdin del server aún vivo");
        stdin
            .write_all(b"esto no es json\n")
            .and_then(|()| stdin.flush())
            .expect("escribir basura al server");
    }
    let received = session
        .responses
        .recv_timeout(REQUEST_TIMEOUT)
        .expect("respuesta -32700 dentro de timeout")
        .expect("la línea del server es JSON");
    assert_eq!(received["error"]["code"], -32700);
    assert_eq!(received["id"], Value::Null);

    // El server sigue vivo y negocia: versión desconocida → default.
    let init = session.request(7, "initialize", json!({ "protocolVersion": "1999-01-01" }));
    assert_eq!(
        init["result"]["protocolVersion"], "2025-06-18",
        "versión no soportada cae al default"
    );

    let code = session.finish();
    assert_eq!(code, 0);
}
