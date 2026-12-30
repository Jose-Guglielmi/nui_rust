//! Lógica pura del protocolo y clasificación de cambios para `view!`.
//!
//! Clasifica cambios de plantilla y valida expresiones del subconjunto hot.

use proc_macro2::TokenStream;
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use syn::visit::{self, Visit};
use syn::visit_mut::{self, VisitMut};

use crate::watch::{Tree, is_image_name, names};

/// Versión wire del sobre que acompaña cada mensaje de `nui dev`.
pub const HOT_PROTOCOL_VERSION: u32 = 2;

/// IR confirmadas por identidad estructural de `view!`, no por posición de
/// archivo. La clave coincide con el ID enviado al runtime.
pub type AppliedViews = BTreeMap<String, String>;

/// Sitio de invocación de una vista en un archivo.
#[derive(Debug, Clone)]
pub struct ViewSite {
    /// Ordinal, comenzando en cero, dentro del archivo.
    pub ordinal: usize,
    /// Línea 1-based de `line!()`.
    pub line: usize,
    /// Columna 1-based de `column!()`.
    pub column: usize,
    /// Tokens de vista, sin el prefijo opcional `ident =>`.
    pub body: TokenStream,
    /// Identificador opcional del contexto UI.
    pub prefix: Option<String>,
    /// Ruta de módulo y función contenedora, sin el nombre de crate.
    pub function_path: Option<String>,
    /// Ordinal de `view!` dentro de la función contenedora.
    pub function_ordinal: Option<usize>,
    /// Cantidad de invocaciones `view!` dentro de esa función.
    pub function_count: usize,
}

/// Clasificación pura de una edición.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// Cambiaron cuerpos de vista y todos se validaron.
    OnlyViews(Vec<(usize, ui_view::ViewNode)>),
    /// No cambió el archivo.
    Unchanged,
    /// Hace falta recompilar.
    NeedsRebuild(String),
    /// Una vista nueva no es válida.
    ViewError {
        line: usize,
        column: usize,
        message: String,
    },
}

/// Respuesta del proceso de aplicación.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// La actualización se aplicó.
    Ok {
        id: String,
        changed: usize,
        added: usize,
        removed: usize,
        reordered: usize,
    },
    /// La app requiere recompilación.
    Rebuild { id: String, reason: String },
}

/// Acción de despacho para los cambios ya observados por el watcher.
#[derive(Debug, PartialEq)]
pub enum HotPlan {
    /// Enviar todas las tramas indicadas.
    Send(Vec<HotMessage>),
    /// Mostrar el diagnóstico y esperar una edición posterior.
    ShowError {
        path: String,
        line: usize,
        column: usize,
        message: String,
    },
    /// Un archivo no se puede leer: mostrar la causa y conservar la app.
    Unreadable(String),
    /// Recompilar y reiniciar, mostrando la causa al usuario.
    Rebuild(String),
}

/// Trama a enviar al proceso activo.
#[derive(Debug, Clone, PartialEq)]
pub enum HotMessage {
    /// Reconciliación de una invocación `view!`.
    View {
        /// Identidad estructural compartida con la macro y el runtime.
        view_id: String,
        /// Ruta relativa del archivo Rust.
        path: String,
        /// Ruta usada para correlacionar la IR aplicada por el watcher.
        source_path: PathBuf,
        /// Ordinal de la invocación dentro del archivo.
        ordinal: usize,
        /// IR textual confirmada por el runtime.
        ir: String,
        /// Trama binaria TCP.
        bytes: Vec<u8>,
    },
    /// Reemplazo de bytes para un asset vigente.
    Asset {
        /// Ruta relativa normalizada dentro de `assets/`.
        path: String,
        /// SHA-256 del payload.
        sha256: String,
        /// Trama binaria TCP versionada.
        bytes: Vec<u8>,
    },
}

/// Decide si los archivos modificados pueden aplicarse sin reconstruir.
pub fn plan_changes(
    changed: &[(PathBuf, String)],
    running: &BTreeMap<PathBuf, String>,
    workspace: &Path,
) -> HotPlan {
    plan_changes_with_applied(changed, running, &BTreeMap::new(), workspace)
}

/// Igual que [`plan_changes`], omitiendo IR ya aplicadas correctamente.
pub fn plan_changes_with_applied(
    changed: &[(PathBuf, String)],
    running: &BTreeMap<PathBuf, String>,
    applied: &AppliedViews,
    workspace: &Path,
) -> HotPlan {
    let mut messages = Vec::new();
    for (path, new_src) in changed {
        let rel = path
            .strip_prefix(workspace)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.display().to_string());
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            return HotPlan::Rebuild(format!("archivo no .rs cambiado: {rel}"));
        }
        let Some(old_src) = running.get(path) else {
            return HotPlan::Rebuild(format!("archivo fuente nuevo o ausente en la app: {rel}"));
        };
        let change = classify(old_src, new_src);
        match change {
            Change::ViewError {
                line,
                column,
                message,
            } => {
                return HotPlan::ShowError {
                    path: rel,
                    line,
                    column,
                    message,
                };
            }
            Change::NeedsRebuild(reason) => {
                return HotPlan::Rebuild(format!("requiere rebuild en {rel}: {reason}"));
            }
            change @ (Change::Unchanged | Change::OnlyViews(_)) => {
                let changed_ordinals: BTreeMap<usize, ()> = match change {
                    Change::OnlyViews(nodes) => nodes
                        .into_iter()
                        .map(|(ordinal, _)| (ordinal, ()))
                        .collect(),
                    Change::Unchanged => BTreeMap::new(),
                    _ => unreachable!(),
                };
                let Ok(sites) = find_views(new_src) else {
                    return HotPlan::Rebuild(format!(
                        "no se pudieron localizar las view! nuevas en {rel}"
                    ));
                };
                for site in sites {
                    let ordinal = site.ordinal;
                    let id = view_id(&rel, &site);
                    let Ok(node) = ui_view::parse_view(site.body) else {
                        return HotPlan::Rebuild(format!(
                            "no se pudo analizar la view! vigente en {rel}"
                        ));
                    };
                    let ir = ui_view::ir::encode(&node);
                    let applied_ir = applied.get(&id);
                    if applied_ir == Some(&ir)
                        || (!changed_ordinals.contains_key(&ordinal) && applied_ir.is_none())
                    {
                        continue;
                    }
                    messages.push(HotMessage::View {
                        view_id: id.clone(),
                        path: rel.clone(),
                        source_path: path.clone(),
                        ordinal,
                        ir: ir.clone(),
                        bytes: encode_view_message(&id, &ir),
                    });
                }
            }
        }
    }
    HotPlan::Send(messages)
}

/// Contexto de una app en ejecución para decidir cómo aplicar un cambio.
#[derive(Clone, Copy)]
pub struct Running<'a> {
    /// Fuentes con los que se compiló.
    pub sources: &'a BTreeMap<PathBuf, String>,
    /// Vistas que ya se reemplazaron en caliente.
    pub applied: &'a AppliedViews,
    /// Archivos que Cargo incorporó en la compilación, si se conocen.
    pub linked: Option<&'a BTreeSet<PathBuf>>,
    pub workspace: &'a Path,
    pub project_root: &'a Path,
}

/// Decide cómo llevar a la app los archivos cambiados.
///
/// Los fuentes se toman del árbol observado, no del disco: así la decisión
/// corresponde a la versión que se está procesando. No tiene efectos y puede
/// consultarse antes de que el guardado termine.
pub fn plan_observed(changed: &[PathBuf], files: &Tree, app: Running<'_>) -> HotPlan {
    let shown = |path: &Path| relative_path(path, app.workspace);
    if let Some((path, error)) = changed
        .iter()
        .find_map(|path| Some((path, files.unreadable.get(path)?)))
    {
        return HotPlan::Unreadable(format!(
            "no se puede leer {}: {error}. La app sigue como estaba y se reintentará \
             cuando el archivo vuelva a estar disponible",
            shown(path)
        ));
    }
    let mut rust_updates = Vec::new();
    let mut others = Vec::new();
    for path in changed {
        let is_rust = path.extension().and_then(|extension| extension.to_str()) == Some("rs");
        if !is_rust || is_project_assets_path(app.project_root, path) {
            others.push(path);
        } else if !files.files.contains_key(path) {
            if app.sources.contains_key(path) || app.linked.is_none_or(|all| all.contains(path)) {
                return HotPlan::Rebuild(format!("archivo fuente eliminado: {}", shown(path)));
            }
        } else if let Some(source) = files.text(path) {
            rust_updates.push((path.clone(), source.to_owned()));
        } else {
            return HotPlan::Rebuild(format!(
                "el archivo Rust no es texto UTF-8: {}",
                shown(path)
            ));
        }
    }

    let mut messages =
        match plan_changes_with_applied(&rust_updates, app.sources, app.applied, app.workspace) {
            HotPlan::Send(messages) => messages,
            other => return other,
        };
    for path in others {
        let relative = is_project_assets_path(app.project_root, path)
            .then(|| path.strip_prefix(app.project_root).ok())
            .flatten()
            .and_then(Path::to_str)
            .map(|relative| relative.replace('\\', "/"));
        let name = path.file_name().and_then(|name| name.to_str());
        let (Some(relative), true) = (relative, name.is_some_and(is_image_name)) else {
            return HotPlan::Rebuild(format!("cambió {}", shown(path)));
        };
        if let Err(reason) = replaceable_image(path, &relative, files, app) {
            return HotPlan::Rebuild(format!("{relative}: {reason}"));
        }
        if !files.files.contains_key(path) {
            if app.linked.is_some_and(|linked| linked.contains(path)) {
                return HotPlan::Rebuild(format!("imagen eliminada: {relative}"));
            }
            continue;
        }
        match asset_message(app.project_root, path) {
            Ok(message) => messages.push(message),
            Err(reason) => return HotPlan::Rebuild(reason),
        }
    }
    HotPlan::Send(messages)
}

/// Trama con el contenido actual de un asset del proyecto.
pub fn asset_message(project_root: &Path, path: &Path) -> Result<HotMessage, String> {
    let (relative, payload) = read_project_asset(project_root, path)?;
    let bytes = ui_view::hot_asset::encode_message(&relative, &payload)
        .map_err(|reason| format!("no se pudo codificar el asset {}: {reason}", path.display()))?;
    Ok(HotMessage::Asset {
        path: relative,
        sha256: ui_view::hot_asset::sha256_hex(&payload),
        bytes,
    })
}

/// ¿El runtime puede mostrar la versión nueva en todos los usos de la imagen?
///
/// Reconoce la imagen por su ruta: `src: "assets/…"` o un `include_bytes!`
/// escrito directamente en `src`. Cualquier otro uso (icono, constante, prop de
/// componente, `build.rs`, otra dependencia con la misma ruta) lleva los bytes
/// dentro del binario y solo cambia al recompilar.
fn replaceable_image(
    path: &Path,
    relative: &str,
    files: &Tree,
    app: Running<'_>,
) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if app
        .linked
        .into_iter()
        .flatten()
        .any(|other| other != path && other.ends_with(relative) && other.is_file())
    {
        return Err("otra dependencia incorpora una imagen con la misma ruta".into());
    }
    for (file, use_of) in [
        ("Cargo.toml", "Cargo.toml la usa al empaquetar"),
        ("build.rs", "build.rs la usa al compilar"),
    ] {
        let text = files.text(&app.project_root.join(file));
        if text.is_some_and(|text| names(text, name)) {
            return Err(use_of.into());
        }
    }
    let current = files
        .files
        .keys()
        .filter_map(|file| Some((file, files.text(file)?)));
    let compiled = app
        .sources
        .iter()
        .map(|(file, source)| (file, source.as_str()));
    let mut embedded = 0;
    for (file, source) in compiled.chain(current) {
        let is_source = file.starts_with(app.project_root)
            && file.extension().and_then(|extension| extension.to_str()) == Some("rs");
        if !is_source || !names(source, name) {
            continue;
        }
        let uses = image_uses(file, source, path)
            .map_err(|_| format!("no se pudo analizar su uso en {}", file.display()))?;
        if uses.total > uses.replaceable {
            return Err(format!(
                "{} la incorpora fuera de `src` de una Image",
                relative_path(file, app.workspace)
            ));
        }
        embedded += uses.total;
    }
    if embedded == 0 && app.linked.is_some_and(|linked| linked.contains(path)) {
        return Err("la app la incorpora al compilar".into());
    }
    Ok(())
}

#[derive(Default)]
struct ImageUses {
    /// Macros `include_*!` que incorporan la imagen.
    total: usize,
    /// Las que están directamente en `src` de una `Image`.
    replaceable: usize,
}

fn image_uses(file: &Path, source: &str, image: &Path) -> Result<ImageUses, String> {
    let tokens: TokenStream = source.parse().map_err(|_| "tokens inválidos")?;
    let mut uses = ImageUses {
        total: count_includes(tokens, file, image),
        replaceable: 0,
    };
    if uses.total == 0 {
        return Ok(uses);
    }
    for site in find_views(source)? {
        let node = ui_view::parse_view(site.body).map_err(|error| error.to_string())?;
        visit_nodes(&node, &mut |node| {
            if node.kind != ui_view::Kind::Image {
                return;
            }
            uses.replaceable += node
                .props
                .iter()
                .filter_map(|(prop, value)| match (prop, value) {
                    (ui_view::PropName::Src, ui_view::Value::Expr(source)) => {
                        embedded_literal(source)
                    }
                    _ => None,
                })
                .filter(|literal| included_file(file, literal) == image)
                .count();
        });
    }
    Ok(uses)
}

fn visit_nodes(node: &ui_view::ViewNode, visit: &mut impl FnMut(&ui_view::ViewNode)) {
    visit(node);
    for child in &node.children {
        match child {
            ui_view::ViewChild::Node(child) => visit_nodes(child, visit),
            ui_view::ViewChild::If(flow) => {
                visit_nodes(&flow.then_node, visit);
                if let Some(other) = &flow.else_node {
                    visit_nodes(other, visit);
                }
            }
            ui_view::ViewChild::For(flow) => visit_nodes(&flow.body, visit),
            ui_view::ViewChild::Component { .. } => {}
        }
    }
}

/// Literal de `ImageSource::Asset(include_bytes!("…"))`, la única forma cuya
/// ruta conoce el runtime. Debe coincidir con la macro `view!`.
fn embedded_literal(source: &str) -> Option<String> {
    fn ungroup(expression: &syn::Expr) -> &syn::Expr {
        match expression {
            syn::Expr::Paren(paren) => ungroup(&paren.expr),
            syn::Expr::Group(group) => ungroup(&group.expr),
            expression => expression,
        }
    }
    let expression = syn::parse_str::<syn::Expr>(source).ok()?;
    let syn::Expr::Call(call) = ungroup(&expression) else {
        return None;
    };
    let syn::Expr::Path(function) = ungroup(&call.func) else {
        return None;
    };
    if function.path.segments.last()?.ident != "Asset" || call.args.len() != 1 {
        return None;
    }
    let syn::Expr::Macro(include) = ungroup(call.args.first()?) else {
        return None;
    };
    if include.mac.path.segments.last()?.ident != "include_bytes" {
        return None;
    }
    syn::parse2::<syn::LitStr>(include.mac.tokens.clone())
        .ok()
        .map(|literal| literal.value())
}

/// Ruta que incluye un literal escrito en `file`, sin consultar el disco.
fn included_file(file: &Path, literal: &str) -> PathBuf {
    let mut result = file.parent().unwrap_or(Path::new("")).to_path_buf();
    for component in Path::new(literal).components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other),
        }
    }
    result
}

/// Cuenta las macros `include_*!` que incorporan `image`, a cualquier
/// profundidad. Si la ruta no es un literal simple basta con que la nombre.
fn count_includes(tokens: TokenStream, file: &Path, image: &Path) -> usize {
    let name = image
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let mut count = 0;
    let mut previous = [false, false];
    for tree in tokens {
        match tree {
            proc_macro2::TokenTree::Ident(ident) => {
                previous = [ident.to_string().starts_with("include"), false];
            }
            proc_macro2::TokenTree::Punct(punct) => {
                previous = [false, previous[0] && punct.as_char() == '!'];
            }
            proc_macro2::TokenTree::Group(group) => {
                let stream = group.stream();
                if !previous[1] {
                    count += count_includes(stream, file, image);
                } else if match syn::parse2::<syn::LitStr>(stream.clone()) {
                    Ok(literal) => included_file(file, &literal.value()) == image,
                    Err(_) => names(&stream.to_string(), name),
                } {
                    count += 1;
                }
                previous = [false, false];
            }
            proc_macro2::TokenTree::Literal(_) => previous = [false, false],
        }
    }
    count
}

fn is_project_assets_path(project_root: &Path, path: &Path) -> bool {
    path.strip_prefix(project_root)
        .ok()
        .and_then(|relative| relative.components().next())
        .is_some_and(|component| component.as_os_str() == "assets")
}

/// Resuelve el archivo real y exige que permanezca dentro del directorio
/// canónico `assets/` del proyecto. El canonicalizado también bloquea symlinks
/// que escapen del proyecto.
pub fn read_project_asset(project_root: &Path, path: &Path) -> Result<(String, Vec<u8>), String> {
    let project_root = crate::paths::canonicalize(project_root).map_err(|error| {
        format!(
            "no se pudo resolver la raíz del proyecto {}: {error}",
            project_root.display()
        )
    })?;
    let assets_root = crate::paths::canonicalize(project_root.join("assets")).map_err(|error| {
        format!("no se pudo resolver la carpeta de assets del proyecto: {error}")
    })?;
    if !assets_root.starts_with(&project_root) {
        return Err("la carpeta assets sale de la raíz del proyecto".into());
    }
    let canonical_path = crate::paths::canonicalize(path).map_err(|error| {
        format!(
            "no se pudo resolver el asset cambiado {}: {error}",
            path.display()
        )
    })?;
    if !canonical_path.starts_with(&assets_root) || !canonical_path.starts_with(&project_root) {
        return Err(format!(
            "ruta fuera de <proyecto>/assets rechazada: {}",
            path.display()
        ));
    }
    let metadata = std::fs::metadata(&canonical_path).map_err(|error| {
        format!(
            "no se pudo inspeccionar el asset {}: {error}",
            path.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "el asset no es un archivo regular: {}",
            path.display()
        ));
    }
    if metadata.len() > ui_view::hot_asset::MAX_ASSET_BYTES as u64 {
        return Err(format!(
            "asset demasiado grande: {} bytes (máximo {})",
            metadata.len(),
            ui_view::hot_asset::MAX_ASSET_BYTES
        ));
    }
    let relative = canonical_path
        .strip_prefix(&project_root)
        .map_err(|_| "ruta de asset fuera del proyecto".to_string())?
        .to_str()
        .ok_or_else(|| "la ruta del asset no es UTF-8".to_string())?
        .replace('\\', "/");
    let relative = ui_view::hot_asset::validate_path(&relative)
        .map_err(|reason| format!("ruta de asset rechazada: {reason}"))?;
    let payload = std::fs::read(&canonical_path)
        .map_err(|error| format!("no se pudo leer el asset {}: {error}", path.display()))?;
    if payload.len() > ui_view::hot_asset::MAX_ASSET_BYTES {
        return Err(format!(
            "asset demasiado grande: {} bytes (máximo {})",
            payload.len(),
            ui_view::hot_asset::MAX_ASSET_BYTES
        ));
    }
    Ok((relative, payload))
}

/// Extrae la IR vigente de cada invocación `view!` de los fuentes ejecutados.
pub fn view_irs(sources: &BTreeMap<PathBuf, String>, workspace: &Path) -> AppliedViews {
    let mut result = BTreeMap::new();
    for (path, source) in sources {
        if let Ok(sites) = find_views(source) {
            for site in sites {
                if let Ok(node) = ui_view::parse_view(site.body.clone()) {
                    let relative = path
                        .strip_prefix(workspace)
                        .map(|path| path.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));
                    let id = view_id(&relative, &site);
                    result.insert(id, ui_view::ir::encode(&node));
                }
            }
        }
    }
    result
}

/// Resultado del análisis de los campos sensibles de los fuentes.
///
/// Distingue un análisis completo (con o sin campos sensibles) de uno que no
/// pudo verificar parte del proyecto. Un fallo nunca equivale a «no hay campos
/// sensibles»: queda como alcance sin verificar y el runtime excluye del
/// snapshot el estado asociado a esos prefijos de identidad.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SensitiveScan {
    /// Identidades `vista:bind` sensibles confirmadas por los fuentes.
    pub identities: Vec<String>,
    /// Prefijos de identidad cuya sensibilidad no pudo verificarse. El prefijo
    /// vacío abarca todas las vistas.
    pub unresolved: Vec<String>,
    /// Motivos legibles, sin contenido de señales ni de fuentes.
    pub reasons: Vec<String>,
}

impl SensitiveScan {
    /// Análisis que no pudo ejecutarse: no se puede garantizar ninguna vista.
    pub fn total(reason: impl Into<String>) -> Self {
        let mut scan = Self::default();
        scan.unresolve(String::new(), reason);
        scan
    }

    /// `true` si cada fuente pudo interpretarse con seguridad.
    pub fn is_complete(&self) -> bool {
        self.unresolved.is_empty()
    }

    fn unresolve(&mut self, prefix: String, reason: impl Into<String>) {
        if !self.unresolved.contains(&prefix) {
            self.unresolved.push(prefix);
        }
        let reason = reason.into();
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }

    /// Deja un único alcance total si lo hay y descarta prefijos redundantes.
    fn normalize(&mut self) {
        if self.unresolved.iter().any(String::is_empty) {
            self.unresolved = vec![String::new()];
        }
        let all = self.unresolved.clone();
        self.unresolved.retain(|prefix| {
            !all.iter()
                .any(|other| other != prefix && prefix.starts_with(other.as_str()))
        });
        self.unresolved.sort();
    }
}

fn relative_path(path: &Path, workspace: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Identidades `vista:bind` de los editores `secure`/`sensitive` declarados en
/// los fuentes, más los alcances que no pudieron verificarse. Las identidades
/// coinciden con las que la macro `view!` registra en el runtime.
///
/// - `sources`: fuentes que hay ahora en disco.
/// - `previous`: fuentes que ejecuta el proceso vivo. Permiten detectar que la
///   estructura de vistas cambió y que una identidad ya no apunta a lo mismo.
/// - `unreadable`: archivos que no pudieron leerse como texto.
///
/// Un archivo que no parsea, una vista cuyo DSL no se interpreta, un `view!`
/// oculto en otra macro, una identidad de línea/columna o duplicada, un archivo
/// ilegible o desaparecido y una estructura que cambió dejan el alcance afectado
/// sin verificar. Ninguno de esos casos se traduce en una lista vacía.
pub fn sensitive_scan(
    sources: &BTreeMap<PathBuf, String>,
    previous: &BTreeMap<PathBuf, String>,
    unreadable: &[PathBuf],
    workspace: &Path,
) -> SensitiveScan {
    let mut scan = SensitiveScan::default();
    for path in unreadable {
        let relative = relative_path(path, workspace);
        scan.unresolve(
            format!("{relative}:"),
            format!("{relative}: archivo ilegible (no es UTF-8 o no se pudo leer)"),
        );
    }
    for (path, old) in previous {
        if !sources.contains_key(path) && !unreadable.contains(path) && mentions_views(old) {
            let relative = relative_path(path, workspace);
            scan.unresolve(
                format!("{relative}:"),
                format!("{relative}: el archivo ya no está en disco"),
            );
        }
    }
    for (path, source) in sources {
        // Evita parsear el resto del proyecto en cada rebuild.
        if !mentions_views(source) {
            // Un archivo que tenía vistas y quedó cortado antes de nombrarlas
            // no declara nada, pero tampoco se puede dar por «sin campos».
            if previous.get(path).is_some_and(|old| mentions_views(old))
                && syn::parse_file(source).is_err()
            {
                let relative = relative_path(path, workspace);
                scan.unresolve(
                    format!("{relative}:"),
                    format!("{relative}: el archivo Rust no se pudo interpretar"),
                );
            }
            continue;
        }
        // Un archivo idéntico al que ejecuta el proceso vivo ya compiló y, si no
        // declara campos sensibles, no puede haber cambiado nada que proteger.
        let changed = previous.get(path).is_none_or(|old| old != source);
        if !changed && !source.contains("secure") && !source.contains("sensitive") {
            continue;
        }
        let relative = relative_path(path, workspace);
        scan_file(&mut scan, &relative, source, previous.get(path));
    }
    if scan
        .identities
        .iter()
        .any(|identity| identity.starts_with('*') || identity.contains('\n'))
    {
        scan.unresolve(
            String::new(),
            "una identidad no se puede transmitir de forma segura",
        );
    }
    scan.normalize();
    scan
}

fn mentions_views(source: &str) -> bool {
    source.contains("view") || source.contains("secure") || source.contains("sensitive")
}

fn scan_file(scan: &mut SensitiveScan, relative: &str, source: &str, previous: Option<&String>) {
    let (sites, hidden) = match find_views_checked(source) {
        Ok(found) => found,
        Err(_) => {
            scan.unresolve(
                format!("{relative}:"),
                format!("{relative}: el archivo Rust no se pudo interpretar"),
            );
            return;
        }
    };
    if hidden {
        scan.unresolve(
            format!("{relative}:"),
            format!("{relative}: hay un view! dentro de otra macro"),
        );
    }
    let mut ids = Vec::with_capacity(sites.len());
    let mut found = Vec::new();
    for site in &sites {
        let id = view_id(relative, site);
        let stable = site.function_path.is_some();
        ids.push(id.clone());
        match ui_view::parse_view(site.body.clone()) {
            Ok(node) => {
                found.extend(
                    node.sensitive_binds()
                        .into_iter()
                        .map(|bind| format!("{id}:{bind}")),
                );
                if !stable && {
                    let body = site.body.to_string();
                    body.contains("secure") || body.contains("sensitive")
                } {
                    scan.unresolve(
                        format!("{relative}:legacy:"),
                        format!(
                            "{relative}:{}: la identidad de la vista depende de línea y columna",
                            site.line
                        ),
                    );
                }
            }
            Err(_) => {
                let prefix = if stable {
                    format!("{id}:")
                } else {
                    format!("{relative}:legacy:")
                };
                scan.unresolve(
                    prefix,
                    format!(
                        "{relative}:{}: el contenido del view! no se pudo interpretar",
                        site.line
                    ),
                );
            }
        }
    }
    let mut sorted = ids.clone();
    sorted.sort();
    if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
        scan.unresolve(
            format!("{relative}:"),
            format!("{relative}: hay identidades de vista duplicadas"),
        );
    }
    if !found.is_empty()
        && let Some(old) = previous
        && old != source
    {
        let same_structure = find_views_checked(old).is_ok_and(|(old_sites, _)| {
            let mut old_ids: Vec<String> = old_sites
                .iter()
                .map(|site| view_id(relative, site))
                .collect();
            old_ids.sort();
            old_ids == sorted
        });
        if !same_structure {
            scan.unresolve(
                format!("{relative}:"),
                format!("{relative}: la estructura de vistas cambió; las identidades anteriores no son comparables"),
            );
        }
    }
    scan.identities.extend(found);
}

/// Trama SAVE. Un análisis completo y sin hallazgos conserva la forma que
/// entienden los clientes anteriores. Si hay identidades o alcances sin
/// verificar, la lista viaja explícita: una línea por identidad y `*prefijo`
/// por alcance. Un análisis fallido nunca produce un `SAVE` normal.
pub fn encode_save_message(scan: &SensitiveScan) -> Vec<u8> {
    if scan.identities.is_empty() && scan.unresolved.is_empty() {
        return b"SAVE\n".to_vec();
    }
    let lines: Vec<String> = scan
        .identities
        .iter()
        .cloned()
        .chain(scan.unresolved.iter().map(|prefix| format!("*{prefix}")))
        .collect();
    let payload = lines.join("\n");
    format!("SAVE {}\n{payload}", payload.len()).into_bytes()
}

/// Busca todas las invocaciones `view!` en orden fuente.
pub fn find_views(src: &str) -> Result<Vec<ViewSite>, String> {
    find_views_checked(src).map(|(sites, _)| sites)
}

/// Como [`find_views`], e indica si hay un `view!` dentro de los tokens de otra
/// macro: `syn` no los expande y el análisis no puede ver sus identidades.
fn find_views_checked(src: &str) -> Result<(Vec<ViewSite>, bool), String> {
    let file = syn::parse_file(src).map_err(|e| e.to_string())?;
    let mut visitor = ViewVisitor {
        hidden: false,
        sites: Vec::new(),
        modules: Vec::new(),
        impls: Vec::new(),
        functions: Vec::new(),
        function_ordinals: Vec::new(),
    };
    visitor.visit_file(&file);
    let mut function_counts = BTreeMap::new();
    for site in &visitor.sites {
        if let Some(function) = &site.function_path {
            *function_counts.entry(function.clone()).or_insert(0) += 1;
        }
    }
    for (ordinal, site) in visitor.sites.iter_mut().enumerate() {
        site.ordinal = ordinal;
        if let Some(function) = &site.function_path {
            site.function_count = function_counts.get(function).copied().unwrap_or(0);
        }
    }
    Ok((visitor.sites, visitor.hidden))
}

struct ViewVisitor {
    hidden: bool,
    sites: Vec<ViewSite>,
    modules: Vec<String>,
    impls: Vec<Option<String>>,
    functions: Vec<String>,
    function_ordinals: Vec<usize>,
}
impl<'ast> Visit<'ast> for ViewVisitor {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.content.is_some() {
            self.modules.push(normalize_ident(&item.ident));
            visit::visit_item_mod(self, item);
            self.modules.pop();
        } else {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.enter_function(normalize_ident(&item.sig.ident), |visitor| {
            visit::visit_item_fn(visitor, item);
        });
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.enter_function(normalize_ident(&item.sig.ident), |visitor| {
            visit::visit_impl_item_fn(visitor, item);
        });
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.enter_function(normalize_ident(&item.sig.ident), |visitor| {
            visit::visit_trait_item_fn(visitor, item);
        });
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let impl_name = if item.generics.params.is_empty() {
            simple_type_path(&item.self_ty)
        } else {
            None
        };
        self.impls.push(impl_name);
        visit::visit_item_impl(self, item);
        self.impls.pop();
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.impls.push(Some(normalize_ident(&item.ident)));
        visit::visit_item_trait(self, item);
        self.impls.pop();
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let is_view = mac.path.segments.last().is_some_and(|s| s.ident == "view");
        if is_view {
            let (body, prefix) = split_view_prefix(mac.tokens.clone());
            let start = mac
                .path
                .segments
                .first()
                .map_or_else(proc_macro2::Span::call_site, |s| s.ident.span())
                .start();
            let function_ordinal = self.function_ordinals.last().copied();
            let function_path =
                if self.functions.is_empty() || self.impls.iter().any(Option::is_none) {
                    None
                } else {
                    let mut segments = self.modules.clone();
                    segments.extend(self.impls.iter().flatten().cloned());
                    segments.extend(self.functions.iter().cloned());
                    Some(segments.join("::"))
                };
            if let Some(counter) = self.function_ordinals.last_mut() {
                *counter += 1;
            }
            self.sites.push(ViewSite {
                ordinal: 0,
                line: start.line,
                column: start.column + 1,
                body,
                prefix,
                function_path,
                function_ordinal,
                function_count: 0,
            });
        }
        if !is_view && tokens_contain_view_macro(mac.tokens.clone()) {
            self.hidden = true;
        }
        visit::visit_macro(self, mac);
    }
}

/// ¿Aparece `view !` entre los tokens, a cualquier profundidad?
fn tokens_contain_view_macro(tokens: TokenStream) -> bool {
    let mut previous_view = false;
    for tree in tokens {
        match tree {
            proc_macro2::TokenTree::Ident(ident) => previous_view = ident == "view",
            proc_macro2::TokenTree::Punct(punct) if punct.as_char() == '!' && previous_view => {
                return true;
            }
            proc_macro2::TokenTree::Group(group) => {
                previous_view = false;
                if tokens_contain_view_macro(group.stream()) {
                    return true;
                }
            }
            _ => previous_view = false,
        }
    }
    false
}

impl ViewVisitor {
    fn enter_function(&mut self, name: String, visit_body: impl FnOnce(&mut Self)) {
        self.functions.push(name);
        self.function_ordinals.push(0);
        visit_body(self);
        self.function_ordinals.pop();
        self.functions.pop();
    }
}

fn normalize_ident(ident: &syn::Ident) -> String {
    ident.to_string().trim_start_matches("r#").to_string()
}

fn simple_type_path(ty: &syn::Type) -> Option<String> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    if path.qself.is_some() {
        return None;
    }
    let mut segments = Vec::new();
    for segment in &path.path.segments {
        if !matches!(segment.arguments, syn::PathArguments::None) {
            return None;
        }
        segments.push(normalize_ident(&segment.ident));
    }
    Some(segments.join("::"))
}

fn split_view_prefix(tokens: TokenStream) -> (TokenStream, Option<String>) {
    let trees: Vec<_> = tokens.into_iter().collect();
    if let (
        Some(proc_macro2::TokenTree::Ident(prefix)),
        Some(proc_macro2::TokenTree::Punct(eq)),
        Some(proc_macro2::TokenTree::Punct(greater)),
    ) = (trees.first(), trees.get(1), trees.get(2))
        && eq.as_char() == '='
        && greater.as_char() == '>'
    {
        let prefix = prefix.to_string().trim_start_matches("r#").to_string();
        (trees.into_iter().skip(3).collect(), Some(prefix))
    } else {
        (trees.into_iter().collect(), None)
    }
}

fn external_module_path(rel_path: &str) -> Vec<String> {
    let components: Vec<_> = rel_path.split('/').collect();
    let Some(src_index) = components.iter().rposition(|component| *component == "src") else {
        return Vec::new();
    };
    let mut modules: Vec<String> = components[src_index + 1..]
        .iter()
        .map(|part| (*part).to_string())
        .collect();
    if modules.first().is_some_and(|part| part == "bin") {
        if modules.len() <= 2 || (modules.len() == 3 && modules[2] == "main.rs") {
            return Vec::new();
        }
        modules.drain(..2);
    }
    let Some(file) = modules.pop() else {
        return Vec::new();
    };
    if file != "mod.rs" && file != "lib.rs" && file != "main.rs" {
        let Some(stem) = Path::new(&file).file_stem().and_then(|stem| stem.to_str()) else {
            return Vec::new();
        };
        modules.push(stem.to_string());
    }
    modules
        .into_iter()
        .map(|module| module.trim_start_matches("r#").to_string())
        .collect()
}

/// Identificador estructural: archivo, módulos/función contenedora y ordinal
/// dentro de esa función. No usa línea ni columna.
pub fn view_id(rel_path: &str, site: &ViewSite) -> String {
    let Some(function) = &site.function_path else {
        return format!("{rel_path}:legacy:{}:{}", site.line, site.column);
    };
    let mut segments = external_module_path(rel_path);
    segments.extend(function.split("::").map(str::to_string));
    format!(
        "{rel_path}:{}#view{}",
        segments.join("::"),
        site.function_ordinal.unwrap_or_default()
    )
}

/// Clasifica la edición comparando el archivo tokenizado con cuerpos de vista neutralizados.
pub fn classify(old_src: &str, new_src: &str) -> Change {
    if old_src == new_src {
        return Change::Unchanged;
    }
    let (Ok(old_file), Ok(new_file)) = (syn::parse_file(old_src), syn::parse_file(new_src)) else {
        return Change::NeedsRebuild("el archivo Rust no pudo parsearse".into());
    };
    let old_sites = match find_views(old_src) {
        Ok(v) => v,
        Err(e) => return Change::NeedsRebuild(e),
    };
    let new_sites = match find_views(new_src) {
        Ok(v) => v,
        Err(e) => return Change::NeedsRebuild(e),
    };
    if old_sites.len() != new_sites.len() {
        return Change::NeedsRebuild("cambió el número de invocaciones view!".into());
    }
    let mut old_norm = old_file;
    let mut new_norm = new_file;
    normalize_views(&mut old_norm);
    normalize_views(&mut new_norm);
    if old_norm.to_token_stream().to_string() != new_norm.to_token_stream().to_string() {
        return Change::NeedsRebuild("hay cambios fuera de invocaciones view!".into());
    }
    if let Some(reason) = view_identity_rebuild_reason(&old_sites, &new_sites) {
        return Change::NeedsRebuild(reason);
    }
    let mut changed = Vec::new();
    for (old, new) in old_sites.iter().zip(&new_sites) {
        if old.body.to_string() != new.body.to_string() {
            let old_node = match ui_view::parse_view(old.body.clone()) {
                Ok(node) => node,
                Err(error) => {
                    return Change::NeedsRebuild(format!(
                        "la view! compilada no pudo analizarse: {error}"
                    ));
                }
            };
            match ui_view::parse_view(new.body.clone()) {
                Ok(node) => {
                    if let Some(reason) = flow_rebuild_reason(&old_node, &node) {
                        return Change::NeedsRebuild(reason);
                    }
                    if let Some(reason) = expression_rebuild_reason(&old_node, &node) {
                        return Change::NeedsRebuild(reason);
                    }
                    changed.push((new.ordinal, node));
                }
                Err(e) => {
                    let span = e.span().start();
                    return Change::ViewError {
                        line: span.line,
                        column: span.column + 1,
                        message: e.to_string(),
                    };
                }
            }
        }
    }
    if changed.is_empty() {
        Change::Unchanged
    } else {
        Change::OnlyViews(changed)
    }
}

fn view_identity_rebuild_reason(old: &[ViewSite], new: &[ViewSite]) -> Option<String> {
    fn counts_and_ids(
        sites: &[ViewSite],
    ) -> Result<(BTreeMap<String, usize>, Vec<String>), String> {
        let mut counts = BTreeMap::new();
        let mut ids = Vec::with_capacity(sites.len());
        for site in sites {
            let Some(function) = &site.function_path else {
                return Err(format!(
                    "no se pudo determinar la función contenedora de view! en línea {}",
                    site.line
                ));
            };
            let Some(ordinal) = site.function_ordinal else {
                return Err(format!(
                    "ordinal estructural ambiguo para view! en línea {}",
                    site.line
                ));
            };
            *counts.entry(function.clone()).or_insert(0) += 1;
            ids.push(format!("{function}#view{ordinal}"));
        }
        ids.sort();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("hay identidades estructurales view! duplicadas o ambiguas".into());
        }
        Ok((counts, ids))
    }

    let (old_counts, _) = match counts_and_ids(old) {
        Ok(result) => result,
        Err(reason) => return Some(reason),
    };
    let (new_counts, _) = match counts_and_ids(new) {
        Ok(result) => result,
        Err(reason) => return Some(reason),
    };
    if old_counts != new_counts {
        let function = old_counts
            .keys()
            .chain(new_counts.keys())
            .find(|function| old_counts.get(*function) != new_counts.get(*function))
            .cloned()
            .unwrap_or_else(|| "desconocida".to_string());
        let old_count = old_counts.get(&function).copied().unwrap_or(0);
        let new_count = new_counts.get(&function).copied().unwrap_or(0);
        return Some(format!(
            "cambió la cantidad de invocaciones view! en `{function}` ({old_count} → {new_count})"
        ));
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
enum FlowContract {
    If {
        condition: String,
        has_else: bool,
    },
    For {
        item: String,
        iterable: String,
        key: String,
    },
}

struct FlowSite {
    path: String,
    depth: usize,
    contract: FlowContract,
}

/// Detecta los cambios de flujo que requieren las closures compiladas de
/// `view!`. Los contratos de `for` permanecen fijos; las condiciones de `if`
/// pueden cambiar si el intérprete acotado las reconoce. Las plantillas,
/// incluso las anidadas, se dejan para el hot apply del runtime.
fn flow_rebuild_reason(old: &ui_view::ViewNode, new: &ui_view::ViewNode) -> Option<String> {
    fn collect(
        node: &ui_view::ViewNode,
        path: &mut Vec<String>,
        depth: usize,
        out: &mut Vec<FlowSite>,
    ) {
        let mut flow_ordinal = 0;
        for child in &node.children {
            match child {
                ui_view::ViewChild::Node(child) => {
                    path.push(format!("{}:{:?}", child.key, child.kind));
                    collect(child, path, depth, out);
                    path.pop();
                }
                ui_view::ViewChild::If(flow) => {
                    let flow_path = format!("{}#flow{flow_ordinal}", path.join("/"));
                    flow_ordinal += 1;
                    out.push(FlowSite {
                        path: flow_path.clone(),
                        depth,
                        contract: FlowContract::If {
                            condition: flow.cond.clone(),
                            has_else: flow.else_node.is_some(),
                        },
                    });
                    path.push(format!("{flow_path}/then"));
                    collect(&flow.then_node, path, depth + 1, out);
                    path.pop();
                    if let Some(other) = &flow.else_node {
                        path.push(format!("{flow_path}/else"));
                        collect(other, path, depth + 1, out);
                        path.pop();
                    }
                }
                ui_view::ViewChild::For(flow) => {
                    let flow_path = format!("{}#flow{flow_ordinal}", path.join("/"));
                    flow_ordinal += 1;
                    out.push(FlowSite {
                        path: flow_path.clone(),
                        depth,
                        contract: FlowContract::For {
                            item: flow.item.clone(),
                            iterable: flow.each.clone(),
                            key: flow.key_expr.clone(),
                        },
                    });
                    path.push(format!("{flow_path}/body"));
                    collect(&flow.body, path, depth + 1, out);
                    path.pop();
                }
                ui_view::ViewChild::Component { .. } => {}
            }
        }
    }

    let mut old_sites = Vec::new();
    let mut new_sites = Vec::new();
    collect(
        old,
        &mut vec![format!("{}:{:?}", old.key, old.kind)],
        0,
        &mut old_sites,
    );
    collect(
        new,
        &mut vec![format!("{}:{:?}", new.key, new.kind)],
        0,
        &mut new_sites,
    );
    if old_sites.len() != new_sites.len() {
        return Some("agregar o quitar bloques if/for requiere rebuild".into());
    }
    for (old, new) in old_sites.iter().zip(&new_sites) {
        if old.path != new.path {
            return Some("se movió un bloque if/for; requiere rebuild".into());
        }
        match (&old.contract, &new.contract) {
            (
                FlowContract::If {
                    condition: before,
                    has_else: old_else,
                },
                FlowContract::If {
                    condition: after,
                    has_else: new_else,
                },
            ) => {
                if old_else != new_else {
                    return Some(
                        "cambió la estructura else del bloque if; requiere rebuild".into(),
                    );
                }
                if before != after
                    && let Some(reason) = hot_expression_rebuild_reason(after)
                {
                    return Some(format!(
                        "expresión fuera del subconjunto: condición if `{after}`: {reason}"
                    ));
                }
            }
            (
                FlowContract::For {
                    item: old_item,
                    iterable: old_iterable,
                    key: old_key,
                },
                FlowContract::For {
                    item: new_item,
                    iterable: new_iterable,
                    key: new_key,
                },
            ) if old_item == new_item && old_key == new_key => {
                if old_iterable != new_iterable {
                    if old.depth > 0 {
                        return Some(
                            "cambiar el iterable de un flujo anidado requiere rebuild".into(),
                        );
                    }
                    if let Some(reason) = hot_iterable_rebuild_reason(new_iterable) {
                        return Some(format!(
                            "iterable fuera del subconjunto hot `{new_iterable}`: {reason}"
                        ));
                    }
                }
            }
            (FlowContract::For { .. }, FlowContract::For { .. }) => {
                return Some("cambió item o key de un bloque for; requiere rebuild".into());
            }
            _ => {
                return Some(
                    "se cambió el tipo u orden de los bloques if/for; requiere rebuild".into(),
                );
            }
        }
    }
    None
}

/// El runtime puede sustituir el origen del `for` solo por otra señal
/// registrada. Se valida primero con el mismo subconjunto del intérprete y
/// luego se limita a una ruta simple, cuyo tipo `Signal<Vec<T>>` se confirma
/// contra el handle compilado antes de aplicar la actualización.
fn hot_iterable_rebuild_reason(source: &str) -> Option<String> {
    if let Some(reason) = hot_expression_rebuild_reason(source) {
        return Some(reason);
    }

    fn is_path(expression: &syn::Expr) -> bool {
        match expression {
            syn::Expr::Path(path) => {
                path.qself.is_none()
                    && path.path.leading_colon.is_none()
                    && path
                        .path
                        .segments
                        .iter()
                        .all(|segment| matches!(segment.arguments, syn::PathArguments::None))
            }
            syn::Expr::Field(field) => is_path(&field.base),
            syn::Expr::Paren(paren) => is_path(&paren.expr),
            syn::Expr::Group(group) => is_path(&group.expr),
            _ => false,
        }
    }

    match syn::parse_str::<syn::Expr>(source) {
        Ok(expression) if is_path(&expression) => None,
        Ok(_) => Some("el origen de `for` debe ser una ruta a una señal registrada".into()),
        Err(error) => Some(format!("sintaxis no reconocida por el intérprete: {error}")),
    }
}

/// Rechaza expresiones que no puede interpretar el runtime sin ejecutar Rust.
fn expression_rebuild_reason(old: &ui_view::ViewNode, new: &ui_view::ViewNode) -> Option<String> {
    type Expression = (String, String, String, String);

    fn add_paths(source: &str, routes: &mut std::collections::HashSet<String>) {
        if let Ok(paths) = ui_view::expression_paths(source) {
            routes.extend(paths);
        }
    }

    /// Copia la extracción de `expand_expression_value_specs` del macro.
    fn direct_expression_routes(
        node: &ui_view::ViewNode,
        routes: &mut std::collections::HashSet<String>,
    ) {
        for (_, value) in &node.props {
            if let ui_view::Value::Expr(expression) = value {
                add_paths(expression, routes);
            }
        }
        for child in &node.children {
            match child {
                ui_view::ViewChild::Node(child) => direct_expression_routes(child, routes),
                ui_view::ViewChild::Component { props, .. } => {
                    for (_, value) in props {
                        if let ui_view::Value::Expr(expression) = value {
                            add_paths(expression, routes);
                        }
                    }
                }
                ui_view::ViewChild::If(_) | ui_view::ViewChild::For(_) => {}
            }
        }
    }

    /// Replica los `binds` que la macro coloca en un scope, además de las
    /// expresiones escalares de ese mismo scope. Los flows hijos se separan.
    fn compiled_scope_routes(
        node: &ui_view::ViewNode,
        extra_sources: &[&str],
    ) -> std::collections::HashSet<String> {
        fn binds(node: &ui_view::ViewNode, routes: &mut std::collections::HashSet<String>) {
            for (_, value) in &node.props {
                if let ui_view::Value::Bind(path) = value {
                    routes.insert(path.clone());
                }
            }
            for child in &node.children {
                match child {
                    ui_view::ViewChild::Node(child) => binds(child, routes),
                    ui_view::ViewChild::If(flow) => {
                        add_paths(&flow.cond, routes);
                        binds(&flow.then_node, routes);
                        if let Some(other) = &flow.else_node {
                            binds(other, routes);
                        }
                    }
                    ui_view::ViewChild::For(flow) => {
                        routes.insert(flow.each.clone());
                    }
                    ui_view::ViewChild::Component { .. } => {}
                }
            }
        }

        let mut routes = std::collections::HashSet::new();
        direct_expression_routes(node, &mut routes);
        binds(node, &mut routes);
        for source in extra_sources {
            add_paths(source, &mut routes);
        }
        routes
    }

    fn collect(
        node: &ui_view::ViewNode,
        location: &mut Vec<String>,
        scope: &str,
        expressions: &mut Vec<Expression>,
        routes: &mut std::collections::HashMap<String, std::collections::HashSet<String>>,
    ) {
        routes
            .entry(scope.to_owned())
            .or_insert_with(|| compiled_scope_routes(node, &[]));
        for (prop, value) in &node.props {
            if let ui_view::Value::Expr(expression) = value {
                expressions.push((
                    scope.to_owned(),
                    location.join("/"),
                    prop.as_str().to_owned(),
                    expression.clone(),
                ));
            }
        }
        let mut flow_ordinal = 0;
        for child in &node.children {
            match child {
                ui_view::ViewChild::Node(child) => {
                    // La key retiene identidad; no usar índice de hermano.
                    location.push(format!("node:{}:{:?}", child.key, child.kind));
                    collect(child, location, scope, expressions, routes);
                    location.pop();
                }
                ui_view::ViewChild::If(flow) => {
                    let flow_path = format!("{}:if{flow_ordinal}", location.join("/"));
                    expressions.push((
                        scope.to_owned(),
                        flow_path.clone(),
                        "condition".into(),
                        flow.cond.clone(),
                    ));
                    let then_scope = format!("{flow_path}/then");
                    routes.insert(
                        then_scope.clone(),
                        compiled_scope_routes(&flow.then_node, &[flow.cond.as_str()]),
                    );
                    location.push(format!(
                        "if{flow_ordinal}/then:{}:{:?}",
                        flow.then_node.key, flow.then_node.kind
                    ));
                    collect(&flow.then_node, location, &then_scope, expressions, routes);
                    location.pop();
                    if let Some(other) = &flow.else_node {
                        let else_scope = format!("{flow_path}/else");
                        routes.insert(
                            else_scope.clone(),
                            compiled_scope_routes(other, &[flow.cond.as_str()]),
                        );
                        location.push(format!(
                            "if{flow_ordinal}/else:{}:{:?}",
                            other.key, other.kind
                        ));
                        collect(other, location, &else_scope, expressions, routes);
                        location.pop();
                    }
                    flow_ordinal += 1;
                }
                ui_view::ViewChild::For(flow) => {
                    let flow_path = format!("{}:for{flow_ordinal}", location.join("/"));
                    expressions.push((
                        scope.to_owned(),
                        flow_path.clone(),
                        "iterable".into(),
                        flow.each.clone(),
                    ));
                    let body_scope = format!("{flow_path}/body");
                    routes.insert(
                        body_scope.clone(),
                        compiled_scope_routes(&flow.body, &[flow.key_expr.as_str()]),
                    );
                    location.push(format!(
                        "for{flow_ordinal}/body:{}:{:?}",
                        flow.body.key, flow.body.kind
                    ));
                    collect(&flow.body, location, &body_scope, expressions, routes);
                    location.pop();
                    flow_ordinal += 1;
                }
                ui_view::ViewChild::Component {
                    name, key, props, ..
                } => {
                    for (prop, value) in props {
                        if let ui_view::Value::Expr(expression) = value {
                            expressions.push((
                                scope.to_owned(),
                                format!("{}/component:{name}:{key}", location.join("/")),
                                prop.clone(),
                                expression.clone(),
                            ));
                        }
                    }
                }
            }
        }
    }

    fn check_routes(
        scope: &str,
        prop: &str,
        location: &str,
        expression: &str,
        routes: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    ) -> Option<String> {
        let registered = routes.get(scope);
        match ui_view::expression_paths(expression) {
            Ok(paths) => {
                if let Some(missing) = paths
                    .into_iter()
                    .find(|path| !registered.is_some_and(|registered| registered.contains(path)))
                {
                    return Some(format!("ruta no registrada en el binario: {missing}"));
                }
            }
            Err(_) => {
                if let Some(reason) = hot_expression_rebuild_reason(expression) {
                    return Some(format!(
                        "expresión fuera del subconjunto: prop {prop} en {location} \
                         ({expression}): {reason}"
                    ));
                }
            }
        }
        if let Some(reason) = hot_expression_rebuild_reason(expression) {
            return Some(format!(
                "expresión fuera del subconjunto: prop {prop} en {location} \
                 ({expression}): {reason}"
            ));
        }
        None
    }

    let root_scope = format!("{}:{:?}", old.key, old.kind);
    let mut old_expressions = Vec::new();
    let mut old_routes = std::collections::HashMap::new();
    collect(
        old,
        &mut vec![root_scope.clone()],
        &root_scope,
        &mut old_expressions,
        &mut old_routes,
    );
    let mut new_expressions = Vec::new();
    let mut new_routes = std::collections::HashMap::new();
    collect(
        new,
        &mut vec![format!("{}:{:?}", new.key, new.kind)],
        &root_scope,
        &mut new_expressions,
        &mut new_routes,
    );
    let old_by_location = old_expressions
        .into_iter()
        .map(|(scope, path, prop, expression)| ((scope, path, prop), expression))
        .collect::<std::collections::HashMap<_, _>>();
    for (scope, path, prop, expression) in new_expressions {
        if old_by_location
            .get(&(scope.clone(), path.clone(), prop.clone()))
            .is_some_and(|old| old == &expression)
        {
            continue;
        }
        if let Some(reason) = check_routes(&scope, &prop, &path, &expression, &old_routes) {
            return Some(reason);
        }
    }
    None
}

/// Reconoce la gramática escalar que el runtime puede interpretar sin ejecutar
/// código Rust arbitrario. La inferencia y los paths enlazados se validan en
/// runtime, donde existe el registro tipado de señales.
/// Diagnóstico preciso para una construcción que el intérprete no ejecuta.
fn hot_expression_rebuild_reason(source: &str) -> Option<String> {
    let expression = match syn::parse_str::<syn::Expr>(source) {
        Ok(expression) => expression,
        Err(error) => {
            return Some(format!("sintaxis no reconocida por el intérprete: {error}"));
        }
    };
    fn supported(expression: &syn::Expr) -> Result<(), String> {
        use syn::{BinOp, Expr, Lit, UnOp};
        match expression {
            Expr::Lit(literal) => match &literal.lit {
                Lit::Bool(_) | Lit::Str(_) => Ok(()),
                Lit::Int(value) if value.suffix().is_empty() => Ok(()),
                Lit::Float(value) if value.suffix().is_empty() => Ok(()),
                Lit::Int(_) | Lit::Float(_) => {
                    Err("sufijos numéricos no admitidos por el intérprete".into())
                }
                _ => Err("literal no admitido; solo bool, número y String".into()),
            },
            Expr::Path(path) => {
                if path.qself.is_none()
                    && path.path.leading_colon.is_none()
                    && path.path.segments.iter().all(|segment| {
                        !segment.ident.to_string().starts_with("r#")
                            && matches!(segment.arguments, syn::PathArguments::None)
                    })
                {
                    Ok(())
                } else {
                    Err("path con calificación, raw identifier o argumentos genéricos".into())
                }
            }
            Expr::Field(field) => {
                if matches!(
                    field.member,
                    syn::Member::Named(_) | syn::Member::Unnamed(_)
                ) {
                    supported(&field.base)
                } else {
                    Err("campo de struct/tupla no admitido".into())
                }
            }
            Expr::Paren(paren) => supported(&paren.expr),
            Expr::Group(group) => supported(&group.expr),
            Expr::Unary(unary) => {
                if matches!(unary.op, UnOp::Not(_) | UnOp::Neg(_)) {
                    supported(&unary.expr)
                } else {
                    Err("operador unario distinto de `!` o `-`".into())
                }
            }
            Expr::Reference(reference) => {
                if reference.mutability.is_none() {
                    supported(&reference.expr)
                } else {
                    Err("referencias mutables no admitidas".into())
                }
            }
            Expr::Binary(binary) => {
                if matches!(
                    binary.op,
                    BinOp::Add(_)
                        | BinOp::Sub(_)
                        | BinOp::Mul(_)
                        | BinOp::Div(_)
                        | BinOp::Rem(_)
                        | BinOp::Eq(_)
                        | BinOp::Ne(_)
                        | BinOp::Lt(_)
                        | BinOp::Le(_)
                        | BinOp::Gt(_)
                        | BinOp::Ge(_)
                        | BinOp::And(_)
                        | BinOp::Or(_)
                ) {
                    supported(&binary.left)?;
                    supported(&binary.right)
                } else {
                    Err(format!(
                        "operador binario `{}` no admitido",
                        binary.op.to_token_stream()
                    ))
                }
            }
            Expr::If(if_expr) => {
                supported(&if_expr.cond)?;
                let Some(then_expression) = single_tail_expression(&if_expr.then_branch) else {
                    return Err("bloque `if` debe contener una sola expresión final".into());
                };
                supported(then_expression)?;
                let Some((_, else_expression)) = &if_expr.else_branch else {
                    return Err("`if` sin rama `else`".into());
                };
                match &**else_expression {
                    Expr::Block(block) => {
                        let Some(expression) = single_tail_expression(&block.block) else {
                            return Err(
                                "bloque `else` debe contener una sola expresión final".into()
                            );
                        };
                        supported(expression)
                    }
                    expression => supported(expression),
                }
            }
            Expr::MethodCall(call) => {
                const METHODS: &[&str] = &[
                    "clone",
                    "to_string",
                    "len",
                    "is_empty",
                    "get",
                    "to_uppercase",
                    "to_lowercase",
                    "trim",
                    "contains",
                    "starts_with",
                    "unwrap_or",
                    "is_some",
                    "is_none",
                    "abs",
                    "min",
                    "max",
                    "round",
                    "floor",
                    "ceil",
                ];
                let method = call.method.to_string();
                if !METHODS.contains(&method.as_str()) {
                    return Err(format!(
                        "método `.{method}()` no admitido (solo hay métodos de lectura seguros)"
                    ));
                }
                let arity_ok = match method.as_str() {
                    "clone" | "to_string" | "len" | "is_empty" | "to_uppercase"
                    | "to_lowercase" | "trim" | "is_some" | "is_none" | "abs" | "round"
                    | "floor" | "ceil" => call.args.is_empty(),
                    "get" => call.args.len() <= 1,
                    _ => call.args.len() == 1,
                };
                if !arity_ok {
                    return Err(format!(
                        "cantidad de argumentos no válida para `.{method}()`"
                    ));
                }
                supported(&call.receiver)?;
                for argument in &call.args {
                    supported(argument)?;
                }
                Ok(())
            }
            Expr::Index(index) => {
                supported(&index.expr)?;
                supported(&index.index)
            }
            Expr::Cast(cast) => {
                supported(&cast.expr)?;
                if is_numeric_type(&cast.ty) {
                    Ok(())
                } else {
                    Err(format!(
                        "cast `as {}` no admitido; se requiere un tipo numérico primitivo",
                        cast.ty.to_token_stream()
                    ))
                }
            }
            Expr::Tuple(tuple) => {
                if tuple.elems.len() < 2 {
                    return Err("tupla unitaria no admitida".into());
                }
                for element in &tuple.elems {
                    supported(element)?;
                }
                Ok(())
            }
            Expr::Match(match_expr) => {
                supported(&match_expr.expr)?;
                let mut has_wildcard = false;
                for arm in &match_expr.arms {
                    if arm.guard.is_some() {
                        return Err("guardas `if` en brazos de `match` no admitidas".into());
                    }
                    if !simple_match_pattern(&arm.pat) {
                        return Err(
                            "patrón de `match` complejo; use literal, variante simple o `_`".into(),
                        );
                    }
                    has_wildcard |= matches!(arm.pat, syn::Pat::Wild(_));
                    supported(&arm.body)?;
                }
                if has_wildcard {
                    Ok(())
                } else {
                    Err("`match` requiere un brazo `_` de respaldo".into())
                }
            }
            Expr::Macro(mac) if mac.mac.path.is_ident("format") => {
                use syn::parse::Parser;
                let parser =
                    syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
                let args = parser
                    .parse2(mac.mac.tokens.clone())
                    .map_err(|_| "`format!` tiene argumentos inválidos".to_string())?;
                let Some(Expr::Lit(first)) = args.first() else {
                    return Err("`format!` requiere un literal de formato".into());
                };
                let Lit::Str(format) = &first.lit else {
                    return Err("`format!` requiere un literal de String".into());
                };
                let mut positional = 0;
                let mut named = std::collections::HashSet::new();
                for argument in args.iter().skip(1) {
                    match argument {
                        Expr::Assign(assign) => {
                            let Expr::Path(path) = &*assign.left else {
                                return Err("los argumentos nombrados de `format!` requieren un identificador".into());
                            };
                            if path.path.segments.len() != 1 {
                                return Err("argumento nombrado de `format!` complejo".into());
                            }
                            named.insert(path.path.segments[0].ident.to_string());
                            supported(&assign.right)?;
                        }
                        argument => {
                            positional += 1;
                            supported(argument)?;
                        }
                    }
                }
                supported_format_literal(&format.value(), positional, &named)
            }
            Expr::Macro(mac) => Err(format!(
                "macro `{}` no admitida (solo `format!`)",
                mac.mac.path.to_token_stream()
            )),
            Expr::Call(_) => Err("llamadas a funciones no admitidas".into()),
            Expr::Closure(_) => Err("closures no admitidas".into()),
            Expr::Block(_) => Err("bloques con sentencias no admitidos".into()),
            Expr::Array(_) | Expr::Repeat(_) => Err("arrays literales no admitidos".into()),
            _ => Err(format!(
                "construcción `{}` no admitida por el intérprete",
                expression.to_token_stream()
            )),
        }
    }

    fn single_tail_expression(block: &syn::Block) -> Option<&syn::Expr> {
        if block.stmts.len() != 1 {
            return None;
        }
        match block.stmts.first()? {
            syn::Stmt::Expr(expression, None) => Some(expression),
            _ => None,
        }
    }

    supported(&expression).err()
}

fn is_numeric_type(ty: &syn::Type) -> bool {
    let syn::Type::Path(path) = ty else {
        return false;
    };
    path.qself.is_none()
        && path.path.segments.len() == 1
        && matches!(
            path.path.segments[0].ident.to_string().as_str(),
            "i8" | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "f32"
                | "f64"
        )
}

fn simple_match_pattern(pattern: &syn::Pat) -> bool {
    use syn::{Lit, Pat};
    match pattern {
        Pat::Wild(_) => true,
        Pat::Lit(lit) => matches!(
            lit.lit,
            Lit::Bool(_) | Lit::Int(_) | Lit::Float(_) | Lit::Str(_)
        ),
        Pat::Path(path) => {
            path.qself.is_none()
                && path
                    .path
                    .segments
                    .iter()
                    .all(|segment| matches!(segment.arguments, syn::PathArguments::None))
        }
        _ => false,
    }
}

fn supported_format_literal(
    format: &str,
    positional_count: usize,
    named_args: &std::collections::HashSet<String>,
) -> Result<(), String> {
    let mut chars = format.chars();
    let mut used_positional = std::collections::HashSet::new();
    let mut used_named = std::collections::HashSet::new();
    let mut next_implicit = 0;
    while let Some(character) = chars.next() {
        match character {
            '{' => {
                let Some(next) = chars.next() else {
                    return Err("placeholder `format!` sin cerrar".into());
                };
                if next == '{' {
                    continue;
                }
                let mut field = String::new();
                let mut closed = next == '}';
                if !closed {
                    field.push(next);
                    for next in chars.by_ref() {
                        if next == '}' {
                            closed = true;
                            break;
                        }
                        field.push(next);
                    }
                }
                if !closed {
                    return Err("placeholder `format!` sin cerrar".into());
                }
                let (key, spec) = field.split_once(':').unwrap_or((&field, ""));
                if key.is_empty() {
                    used_positional.insert(next_implicit);
                    next_implicit += 1;
                } else if let Ok(index) = key.parse::<usize>() {
                    if index >= positional_count {
                        return Err(format!(
                            "índice posicional `{{{key}}}` fuera de rango para {positional_count} argumentos"
                        ));
                    }
                    used_positional.insert(index);
                } else if named_args.contains(key) {
                    used_named.insert(key.to_owned());
                } else if syn::parse_str::<syn::Ident>(key).is_err() {
                    return Err(format!(
                        "placeholder nombrado `{{{key}}}` no es un identificador Rust"
                    ));
                }
                if !format_spec_supported(spec) {
                    return Err(format!("especificador `:{spec}` no admitido en `format!`"));
                }
            }
            '}' if chars.next() == Some('}') => {}
            '}' => return Err("`}` sin escape en literal de `format!`".into()),
            _ => {}
        }
    }
    if used_positional.len() != positional_count
        || used_positional
            .iter()
            .any(|index| *index >= positional_count)
    {
        Err(format!(
            "`format!` usa {} argumentos posicionales de los {positional_count} recibidos",
            used_positional.len()
        ))
    } else if let Some(unused) = named_args.iter().find(|name| !used_named.contains(*name)) {
        Err(format!(
            "argumento nombrado `{unused}` no usado por `format!`"
        ))
    } else {
        Ok(())
    }
}

fn format_spec_supported(spec: &str) -> bool {
    if spec.is_empty() || spec == "?" {
        return true;
    }
    let mut rest = spec;
    let has_alignment = rest
        .chars()
        .next()
        .is_some_and(|character| matches!(character, '<' | '>' | '^'));
    if has_alignment {
        rest = &rest[1..];
    }
    let (width, precision) = match rest.split_once('.') {
        Some((width, precision)) => (width, Some(precision)),
        None => (rest, None),
    };
    !(has_alignment && width.is_empty())
        && !(width.len() > 1 && width.starts_with('0'))
        && width.chars().all(|ch| ch.is_ascii_digit())
        && precision.is_none_or(|precision| {
            !precision.is_empty() && precision.chars().all(|ch| ch.is_ascii_digit())
        })
}

fn normalize_views(file: &mut syn::File) {
    struct Normalizer;
    impl VisitMut for Normalizer {
        fn visit_block_mut(&mut self, block: &mut syn::Block) {
            block.stmts.retain(|statement| {
                let is_view_macro = |mac: &syn::Macro| {
                    mac.path
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "view")
                };
                !match statement {
                    syn::Stmt::Macro(statement) => is_view_macro(&statement.mac),
                    syn::Stmt::Expr(syn::Expr::Macro(expression), _) => {
                        is_view_macro(&expression.mac)
                    }
                    _ => false,
                }
            });
            visit_mut::visit_block_mut(self, block);
        }

        fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
            if mac.path.segments.last().is_some_and(|s| s.ident == "view") {
                mac.tokens = "NUI_VIEW_BODY".parse().expect("token fijo válido");
            } else {
                visit_mut::visit_macro_mut(self, mac);
            }
        }
    }
    Normalizer.visit_file_mut(file);
}

/// Codifica una trama `VIEW <id> <longitud>\n` seguida por el IR UTF-8.
pub fn encode_view_message(id: &str, ir: &str) -> Vec<u8> {
    let mut bytes = format!("VIEW {id} {}\n", ir.len()).into_bytes();
    bytes.extend_from_slice(ir.as_bytes());
    bytes
}

/// Añade identidad de sesión/generación y baseline a una trama existente.
pub fn encode_protocol_message(
    session: &str,
    generation: u64,
    baseline: u64,
    frame: &[u8],
) -> Vec<u8> {
    let mut bytes = format!(
        "NUI {} {session} {generation} {baseline}\n",
        HOT_PROTOCOL_VERSION
    )
    .into_bytes();
    bytes.extend_from_slice(frame);
    bytes
}

/// Respuesta protocolizada. El payload es una línea heredada (`OK`, `REBUILD`,
/// `ASSET_OK`, etc.) sin salto final.
pub fn encode_protocol_reply(
    session: &str,
    generation: u64,
    baseline: u64,
    payload: &str,
) -> String {
    format!(
        "NUI_REPLY {} {session} {generation} {baseline} {payload}\n",
        HOT_PROTOCOL_VERSION
    )
}

/// Respuesta recibida con identidad y baseline confirmados por la app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolReply {
    /// Sesión `nui dev` que emitió la respuesta.
    pub session: String,
    /// Generación del proceso de app.
    pub generation: u64,
    /// Baseline de IR confirmado por la app.
    pub baseline: u64,
    /// Respuesta del comando encapsulado.
    pub payload: String,
}

/// Parsea la envoltura de respuesta y diagnostica incompatibilidad de versión.
pub fn parse_protocol_reply(line: &str) -> Result<ProtocolReply, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    let mut fields = line.splitn(6, ' ');
    if fields.next() != Some("NUI_REPLY") {
        return Err(format!(
            "respuesta sin sobre de protocolo hot v{HOT_PROTOCOL_VERSION}: {line}"
        ));
    }
    let version = fields
        .next()
        .and_then(|field| field.parse::<u32>().ok())
        .ok_or_else(|| "respuesta hot sin versión de protocolo válida".to_string())?;
    if version != HOT_PROTOCOL_VERSION {
        return Err(format!(
            "versión de protocolo hot incompatible: uidectl espera v{HOT_PROTOCOL_VERSION}, \
             la app respondió v{version}"
        ));
    }
    let session = fields
        .next()
        .filter(|field| !field.is_empty())
        .ok_or_else(|| "respuesta hot sin sesión".to_string())?;
    let generation = fields
        .next()
        .and_then(|field| field.parse::<u64>().ok())
        .ok_or_else(|| "generación de sesión inválida en respuesta hot".to_string())?;
    let baseline = fields
        .next()
        .and_then(|field| field.parse::<u64>().ok())
        .ok_or_else(|| "baseline inválido en respuesta hot".to_string())?;
    let payload = fields
        .next()
        .ok_or_else(|| "respuesta hot sin payload".to_string())?;
    Ok(ProtocolReply {
        session: session.to_owned(),
        generation,
        baseline,
        payload: payload.to_owned(),
    })
}

/// Codifica un diagnóstico para el overlay de la app.
pub fn encode_error_message(message: &str) -> Vec<u8> {
    let mut bytes = format!("ERROR {}\n", message.len()).into_bytes();
    bytes.extend_from_slice(message.as_bytes());
    bytes
}

/// Respuesta de una actualización binaria de asset.
#[derive(Debug, PartialEq, Eq)]
pub enum AssetReply {
    /// El runtime verificó el hash y actualizó esta cantidad de imágenes.
    Ok { sha256: String, updated: usize },
    /// El runtime rechazó la ruta, hash o aplicación.
    Rejected(String),
}

/// Parsea una respuesta `ASSET_OK` o `ASSET_REJECT`.
pub fn parse_asset_reply(line: &str) -> Result<AssetReply, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(reason) = line.strip_prefix("ASSET_REJECT ") {
        return Ok(AssetReply::Rejected(reason.to_owned()));
    }
    let fields: Vec<_> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["ASSET_OK", sha256, updated] if sha256.len() == 64 => Ok(AssetReply::Ok {
            sha256: (*sha256).to_ascii_lowercase(),
            updated: updated
                .parse()
                .map_err(|_| "contador de imágenes actualizado inválido")?,
        }),
        _ => Err("respuesta de asset inválida".into()),
    }
}

/// Conserva hasta quince líneas de diagnóstico Rust con código y ubicación.
pub fn relevant_cargo_errors(output: &str) -> String {
    let lines: Vec<_> = output.lines().collect();
    let mut selected = Vec::new();
    let mut index = 0;
    while index < lines.len() && selected.len() < 15 {
        let line = lines[index].trim_start();
        let is_error = (line.starts_with("error[") || line.starts_with("error:"))
            && !line.starts_with("error: could not compile");
        if !is_error {
            index += 1;
            continue;
        }
        selected.push(lines[index]);
        index += 1;

        // Diagnóstico rustc: conservar la ubicación y el bloque de código,
        // ignorando envoltorios de cargo-ndk/cargo y mensajes de resumen.
        while index < lines.len() && selected.len() < 15 {
            let trimmed = lines[index].trim_start();
            if trimmed.starts_with("error[") || trimmed.starts_with("error:") {
                break;
            }
            if trimmed.starts_with("--> ") {
                selected.push(lines[index]);
                index += 1;
                let mut snippet = 0;
                while index < lines.len() && snippet < 6 && selected.len() < 15 {
                    let next = lines[index];
                    let t = next.trim_start();
                    if t.starts_with("error[")
                        || t.starts_with("error:")
                        || t.contains("could not compile")
                    {
                        break;
                    }
                    if t.starts_with("warning:") || t.starts_with("For more information") {
                        break;
                    }
                    selected.push(next);
                    index += 1;
                    snippet += 1;
                }
                break;
            }
            if trimmed.contains("could not compile") || trimmed.starts_with("warning:") {
                index += 1;
                continue;
            }
            // Include a short rustc continuation only until its source span.
            index += 1;
        }
    }
    if selected.is_empty() {
        "No se encontró un diagnóstico de Rust en la salida de cargo.".into()
    } else {
        selected.join("\n")
    }
}

/// Combina ambos pipes sin perder diagnósticos que el wrapper emite por stdout.
pub fn cargo_output(stdout: &str, stderr: &str) -> String {
    if stdout.is_empty() {
        stderr.to_owned()
    } else if stderr.is_empty() {
        stdout.to_owned()
    } else {
        format!("{stdout}\n{stderr}")
    }
}

/// Trama que borra el diagnóstico anterior.
pub const CLEAR_MESSAGE: &[u8] = b"CLEAR\n";

/// Parsea una línea de respuesta de la aplicación.
pub fn parse_reply(line: &str) -> Result<Reply, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("REBUILD ") {
        let (id, reason) = rest
            .split_once(' ')
            .ok_or_else(|| "respuesta REBUILD inválida".to_string())?;
        return Ok(Reply::Rebuild {
            id: id.into(),
            reason: reason.into(),
        });
    }
    let fields: Vec<_> = line.split(' ').collect();
    match fields.as_slice() {
        ["OK", id, c, a, r, o] => Ok(Reply::Ok {
            id: (*id).into(),
            changed: c.parse().map_err(|_| "contador changed inválido")?,
            added: a.parse().map_err(|_| "contador added inválido")?,
            removed: r.parse().map_err(|_| "contador removed inválido")?,
            reordered: o.parse().map_err(|_| "contador reordered inválido")?,
        }),
        _ => Err("respuesta hot reload inválida".into()),
    }
}

#[cfg(test)]
#[path = "hot_reload/observed_tests.rs"]
mod observed_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const A: &str = r#"fn x() { ui::view!(ui => Column { key: "root" }) }"#;

    /// Plan sobre lo que hay ahora en disco.
    fn plan_changed_files_with_applied(
        changed: &[PathBuf],
        running: &BTreeMap<PathBuf, String>,
        applied: &AppliedViews,
        workspace: &Path,
        project_root: &Path,
    ) -> HotPlan {
        let files = crate::watch::Reader::new(
            &[project_root.to_path_buf()],
            &project_root.join("target"),
            crate::watch::WatchFilter::All,
        )
        .fresh()
        .unwrap();
        let [workspace, project_root] =
            [workspace, project_root].map(|dir| crate::paths::canonicalize(dir).unwrap());
        let changed: Vec<_> = changed
            .iter()
            .map(|path| crate::paths::canonicalize(path).unwrap())
            .collect();
        plan_observed(
            &changed,
            &files,
            Running {
                sources: running,
                applied,
                linked: None,
                workspace: &workspace,
                project_root: &project_root,
            },
        )
    }

    struct TempAssets(PathBuf);
    impl TempAssets {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "nui-hot-assets-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(path.join("assets")).unwrap();
            Self(path)
        }
    }
    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn planifica_asset_binario_con_hash_y_rechaza_fuera_del_proyecto() {
        let project = TempAssets::new();
        let asset = project.0.join("assets/icon.png");
        std::fs::write(&asset, b"png-bytes").unwrap();
        let (relative, bytes) = read_project_asset(&project.0, &asset).unwrap();
        assert_eq!(relative, "assets/icon.png");
        assert_eq!(bytes, b"png-bytes");

        let outside = project.0.with_extension("outside");
        std::fs::write(&outside, b"no").unwrap();
        assert!(
            read_project_asset(&project.0, &outside)
                .unwrap_err()
                .contains("fuera")
        );
        #[cfg(unix)]
        {
            let escape = project.0.join("assets/escape.png");
            std::os::unix::fs::symlink(&outside, &escape).unwrap();
            assert!(
                read_project_asset(&project.0, &escape)
                    .unwrap_err()
                    .contains("fuera")
            );
        }
        let _ = std::fs::remove_file(outside);

        let plan = plan_changed_files_with_applied(
            std::slice::from_ref(&asset),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &project.0,
            &project.0,
        );
        let HotPlan::Send(messages) = plan else {
            panic!("el asset debe enviarse sin rebuild");
        };
        let [
            HotMessage::Asset {
                path,
                sha256,
                bytes: frame,
                ..
            },
        ] = messages.as_slice()
        else {
            panic!("se esperaba una trama ASSET");
        };
        assert_eq!(path, "assets/icon.png");
        assert_eq!(sha256, &ui_view::hot_asset::sha256_hex(b"png-bytes"));
        assert!(frame.starts_with(b"ASSET 1 "));
    }

    #[test]
    fn respuesta_asset_valida_hash_y_contador() {
        let hash = ui_view::hot_asset::sha256_hex(b"img");
        assert_eq!(
            parse_asset_reply(&format!("ASSET_OK {hash} 3\n")).unwrap(),
            AssetReply::Ok {
                sha256: hash,
                updated: 3
            }
        );
        assert_eq!(
            parse_asset_reply("ASSET_REJECT ruta inválida\n").unwrap(),
            AssetReply::Rejected("ruta inválida".into())
        );
        assert!(parse_asset_reply("ASSET_OK short 0\n").is_err());
    }

    #[test]
    fn planifica_envio_y_rebuild() {
        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/a.rs");
        let running = BTreeMap::from([(file.clone(), A.to_string())]);
        let changed = vec![(file.clone(), A.replace("root", "next"))];
        let HotPlan::Send(messages) = plan_changes(&changed, &running, workspace) else {
            panic!("debía enviar")
        };
        assert_eq!(messages.len(), 1);
        assert!(matches!(messages[0], HotMessage::View { ordinal: 0, .. }));
        let added = vec![(workspace.join("src/new.rs"), A.to_string())];
        assert!(matches!(
            plan_changes(&added, &running, workspace),
            HotPlan::Rebuild(reason) if reason.contains("src/new.rs")
        ));
    }

    #[test]
    fn plan_rebuild_informa_cambio_fuera_de_view_y_archivo_no_rust() {
        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/a.rs");
        let running = BTreeMap::from([(file.clone(), A.to_string())]);
        let source_edit = A.replace("fn x", "fn y");
        assert!(matches!(
            plan_changes(&[(file.clone(), source_edit)], &running, workspace),
            HotPlan::Rebuild(reason)
                if reason.contains("fuera de invocaciones view!") && reason.contains("src/a.rs")
        ));
        assert!(matches!(
            plan_changes(
                &[(workspace.join("assets/icon.png"), "asset".into())],
                &running,
                workspace,
            ),
            HotPlan::Rebuild(reason) if reason.contains("archivo no .rs cambiado")
        ));
    }
    #[test]
    fn omite_ir_ya_aplicada_y_lista_vacia_no_requiere_rebuild() {
        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/a.rs");
        let running = BTreeMap::from([(file.clone(), A.to_string())]);
        let changed_source = A.replace("root", "next");
        let parsed =
            ui_view::parse_view(find_views(&changed_source).unwrap()[0].body.clone()).unwrap();
        let ir = ui_view::ir::encode(&parsed);
        let site = &find_views(&changed_source).unwrap()[0];
        let id = view_id("src/a.rs", site);
        let applied = BTreeMap::from([(id, ir)]);
        assert_eq!(
            plan_changes_with_applied(
                &[(file.clone(), changed_source.clone())],
                &running,
                &applied,
                workspace,
            ),
            HotPlan::Send(Vec::new()),
        );
        assert_eq!(
            plan_changes_with_applied(&[], &running, &applied, workspace),
            HotPlan::Send(Vec::new()),
        );
    }

    #[test]
    fn al_revertir_envia_ir_compilada_y_deduplica_el_revertido() {
        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/a.rs");
        let running = BTreeMap::from([(file.clone(), A.to_string())]);
        let edited = A.replace("root", "edited");

        let HotPlan::Send(edited_messages) =
            plan_changes(&[(file.clone(), edited)], &running, workspace)
        else {
            panic!("la edición debía enviarse");
        };
        assert_eq!(edited_messages.len(), 1);
        let HotMessage::View {
            view_id: edited_view_id,
            ir: edited_ir,
            ..
        } = &edited_messages[0]
        else {
            panic!("se esperaba una actualización de vista")
        };
        let mut applied = BTreeMap::from([(edited_view_id.clone(), edited_ir.clone())]);

        let HotPlan::Send(revert_messages) = plan_changes_with_applied(
            &[(file.clone(), A.to_string())],
            &running,
            &applied,
            workspace,
        ) else {
            panic!("el revert debía enviarse");
        };
        assert_eq!(revert_messages.len(), 1);
        let HotMessage::View {
            view_id: reverted_view_id,
            ir: reverted_ir,
            ..
        } = &revert_messages[0]
        else {
            panic!("se esperaba una actualización de vista")
        };
        let original_node = ui_view::parse_view(find_views(A).unwrap()[0].body.clone()).unwrap();
        assert_eq!(*reverted_ir, ui_view::ir::encode(&original_node));

        applied.insert(reverted_view_id.clone(), reverted_ir.clone());
        assert_eq!(
            plan_changes_with_applied(
                &[(file.clone(), A.to_string())],
                &running,
                &applied,
                workspace,
            ),
            HotPlan::Send(Vec::new()),
        );
    }
    #[test]
    fn views_and_prefix() {
        let v = find_views(A).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].prefix.as_deref(), Some("ui"));
        assert_eq!(v[0].ordinal, 0);
        assert!(v[0].line > 0 && v[0].column > 0);
        assert_eq!(v[0].function_path.as_deref(), Some("x"));
        assert_eq!(v[0].function_ordinal, Some(0));
        assert_eq!(view_id("src/app.rs", &v[0]), "src/app.rs:app::x#view0");
    }

    #[test]
    fn stable_view_id_survives_inserted_lines_and_next_edit_stays_hot() {
        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/a.rs");
        let source = r#"fn screen() {
            ui::view!(ui => Column {
                key: "root",
                Text { key: "label", text: "old" }
            })
        }"#;
        let initial = find_views(source).unwrap();
        let initial_id = view_id("src/a.rs", &initial[0]);
        let shifted = format!("// comentario insertado antes de la función\n{source}");
        assert_eq!(
            plan_changes(
                &[(file.clone(), shifted.clone())],
                &BTreeMap::from([(file.clone(), source.to_string())]),
                workspace,
            ),
            HotPlan::Send(Vec::new()),
            "la inserción de líneas sin cambios de AST no envía una vista"
        );

        let edited = shifted.replace("text: \"old\"", "text: \"new\"");
        let HotPlan::Send(messages) = plan_changes(
            &[(file.clone(), edited.clone())],
            &BTreeMap::from([(file.clone(), shifted)]),
            workspace,
        ) else {
            panic!("la edición siguiente debe ser hot");
        };
        let HotMessage::View { bytes, .. } = &messages[0] else {
            panic!("se esperaba una trama VIEW");
        };
        assert!(
            bytes.starts_with(format!("VIEW {initial_id} ").as_bytes()),
            "la identidad no depende de la línea: {initial_id}"
        );
    }

    #[test]
    fn moving_or_adding_a_view_across_function_boundaries_rebuilds() {
        let old = r#"
            fn first() { ui::view!(Column { key: "a" }) }
            fn second() { ui::view!(Column { key: "b" }) }
        "#;
        let moved = r#"
            fn first() {}
            fn second() {
                ui::view!(Column { key: "b" });
                ui::view!(Column { key: "a" })
            }
        "#;
        assert!(matches!(
            classify(old, moved),
            Change::NeedsRebuild(reason) if reason.contains("cantidad de invocaciones view!")
        ));
    }
    #[test]
    fn view_edit_only() {
        let b = A.replace("root", "other");
        assert!(matches!(classify(A, &b), Change::OnlyViews(_)));
    }
    #[test]
    fn flow_template_literals_and_props_are_hot_but_contract_changes_rebuild() {
        let old = r#"
            fn x() {
                ui::view!(ui => Column { key: "root",
                    if model.visible {
                        Text { key: "label", text: "old" }
                    }
                    for item in model.items, key = item.id {
                        Text { key: "row", text: "old" }
                    }
                })
            }
        "#;
        let body_edit = old
            .replace("text: \"old\"", "text: \"new\"")
            .replace("key: \"row\"", "key: \"row\", color: \"#123456\"");
        assert!(matches!(classify(old, &body_edit), Change::OnlyViews(_)));

        let changed_condition = old.replace("model.visible", "model.visible && model.visible");
        assert!(matches!(
            classify(old, &changed_condition),
            Change::OnlyViews(_)
        ));
        let changed_iterable = old.replace("model.items", "model.other_items");
        assert!(matches!(
            classify(old, &changed_iterable),
            Change::NeedsRebuild(reason)
                if reason.contains("ruta no registrada en el binario: model.other_items")
        ));
        let changed_key = old.replace("item.id", "item.uuid");
        assert!(matches!(
            classify(old, &changed_key),
            Change::NeedsRebuild(reason) if reason.contains("key")
        ));
    }

    #[test]
    fn matriz_de_clasificacion_separa_ediciones_hot_y_motivos_de_rebuild() {
        let root = |body: &str| format!("fn x() {{ ui::view!({body}) }}");
        let base = root(r#"Column { key: "root", Text { key: "label", text: "antes" } }"#);
        let simple_if = root(
            r#"Column { key: "root", Text { key: "enabled", text: bind(model.enabled) } if model.visible { Text { key: "then", text: "antes" } } }"#,
        );
        let simple_if_else = root(
            r#"Column { key: "root", Text { key: "enabled", text: bind(model.enabled) } if model.visible { Text { key: "then", text: "antes" } } else { Text { key: "else", text: "antes" } } }"#,
        );
        let simple_for = root(
            r#"Column { key: "root", for item in model.items, key = item.id { Text { key: "row", text: "antes" } } }"#,
        );

        let rebuilds = [
            (
                "Rust inválido",
                "fn x() {".to_string(),
                base.clone(),
                "no pudo parsearse",
            ),
            (
                "vista compilada inválida",
                r#"fn x() { ui::view!(Column { key: "root", desconocida: 1 }) }"#.to_string(),
                base.clone(),
                "compilada no pudo analizarse",
            ),
            (
                "cantidad de vistas",
                base.clone(),
                format!("{base} fn y() {{ ui::view!(Text {{ key: \"otra\", text: \"x\" }}) }}"),
                "número de invocaciones",
            ),
            (
                "código exterior",
                base.clone(),
                base.replace("fn x", "fn y"),
                "fuera de invocaciones view!",
            ),
            (
                "flujo agregado",
                base.clone(),
                simple_if.clone(),
                "agregar o quitar bloques if/for",
            ),
            (
                "flujo quitado",
                simple_if.clone(),
                base.clone(),
                "agregar o quitar bloques if/for",
            ),
            (
                "condición if fuera del subconjunto",
                simple_if.clone(),
                simple_if.replace("model.visible", "model.visible && ready()"),
                "expresión fuera del subconjunto",
            ),
            (
                "else agregado",
                simple_if.clone(),
                simple_if_else.clone(),
                "estructura else",
            ),
            (
                "ubicación if",
                simple_if.clone(),
                root(
                    r#"Column { key: "root", Row { key: "row", if model.visible { Text { key: "then", text: "antes" } } } }"#,
                ),
                "se movió un bloque",
            ),
            (
                "item for",
                simple_for.clone(),
                simple_for.replace("for item", "for row"),
                "cambió item o key",
            ),
            (
                "key for",
                simple_for.clone(),
                simple_for.replace("item.id", "item.uuid"),
                "cambió item o key",
            ),
            (
                "orden/tipo de flujos",
                root(
                    r#"Column { key: "root", if model.visible { Text { key: "then", text: "x" } } for item in model.items, key = item.id { Text { key: "row", text: "x" } } }"#,
                ),
                root(
                    r#"Column { key: "root", for item in model.items, key = item.id { Text { key: "row", text: "x" } } if model.visible { Text { key: "then", text: "x" } } }"#,
                ),
                "tipo u orden",
            ),
            (
                "expresión Rust",
                r#"fn x() { ui::view!(Column { key: "root", padding: { spacing() } }) }"#
                    .to_string(),
                r#"fn x() { ui::view!(Column { key: "root", padding: { other_spacing() } }) }"#
                    .to_string(),
                "expresión fuera del subconjunto",
            ),
        ];

        for (case, old, new, reason) in rebuilds {
            match classify(&old, &new) {
                Change::NeedsRebuild(actual) => assert!(
                    actual.contains(reason),
                    "caso {case}: motivo inesperado {actual:?}; se esperaba {reason:?}"
                ),
                other => panic!("caso {case}: se esperaba un único rebuild, llegó {other:?}"),
            }
        }

        let hot = base.replace("antes", "después");
        match classify(&base, &hot) {
            Change::OnlyViews(views) => assert_eq!(views.len(), 1),
            other => panic!("la edición de literal debe ser hot, no rebuild: {other:?}"),
        }

        let supported_condition =
            simple_if.replace("model.visible", "model.visible && model.enabled");
        assert!(matches!(
            classify(&simple_if, &supported_condition),
            Change::OnlyViews(_)
        ));
    }

    #[test]
    fn iterable_for_hot_requiere_path_del_subconjunto_y_anidado_sigue_rebuild() {
        let root = |body: &str| format!("fn x() {{ ui::view!({body}) }}");
        let simple = root(
            r#"Column { key: "root",
                for item in model.items, key = item.id {
                    Text { key: "row", text: "x" }
                }
            }"#,
        );
        assert!(matches!(
            classify(
                &simple,
                &simple.replace("model.items", "model.alternate_items")
            ),
            Change::NeedsRebuild(reason)
                if reason.contains("ruta no registrada en el binario: model.alternate_items")
        ));
        assert!(matches!(
            classify(
                &simple,
                &simple.replace("model.items", "model.items.clone()")
            ),
            Change::ViewError { .. }
        ));

        let nested = root(
            r#"Column { key: "root",
                if model.visible {
                    Column { key: "branch",
                        for item in model.items, key = item.id {
                            Text { key: "row", text: "x" }
                        }
                    }
                }
            }"#,
        );
        assert!(matches!(
            classify(
                &nested,
                &nested.replace("model.items", "model.alternate_items")
            ),
            Change::NeedsRebuild(reason) if reason.contains("flujo anidado")
        ));
    }

    #[test]
    fn clasifica_cambio_de_token_tipado_como_edicion_de_vista_hot() {
        let old = r##"fn x() {
            ui::view!(Text { key: "label", text: "x", color: token(primary) })
        }"##;
        let new = old.replace("token(primary)", "token(on_surface)");
        let Change::OnlyViews(changed) = classify(old, &new) else {
            panic!("el token tipado debe viajar por la IR hot");
        };
        assert!(matches!(
            changed.as_slice(),
            [(_, ui_view::ViewNode {
                props,
                ..
            })] if props.iter().any(|(prop, value)| {
                *prop == ui_view::PropName::Color
                    && value == &ui_view::Value::Token("on_surface".into())
            })
        ));
    }

    #[test]
    fn expresiones_fuera_del_subconjunto_rebuild_y_cambios_anidados_son_hot() {
        let old_expr = r#"fn x() { ui::view!(Column { key: "root", padding: { spacing() } }) }"#;
        let new_expr = old_expr.replace("spacing()", "other_spacing()");
        assert!(matches!(
            classify(old_expr, &new_expr),
            Change::NeedsRebuild(reason) if reason.contains("expresión fuera del subconjunto")
        ));

        let old_nested = r#"fn x() { ui::view!(Column { key: "root",
            if model.visible { Column { key: "branch",
                for item in model.items, key = item.id {
                    Text { key: "label", text: "old" }
                }
            } }
        }) }"#;
        let new_nested = old_nested.replace("text: \"old\"", "text: \"new\"");
        assert!(matches!(
            classify(old_nested, &new_nested),
            Change::OnlyViews(_)
        ));

        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/a.rs");
        let flow_source = r#"fn x() { ui::view!(Column { key: "root",
            Text { key: "label", text: "old" }
            Text { key: "enabled", text: bind(model.enabled) }
            if model.visible { Text { key: "then", text: "visible" } }
        }) }"#;
        let running = BTreeMap::from([(file.clone(), flow_source.to_owned())]);
        let supported_condition =
            flow_source.replace("model.visible", "model.visible && model.enabled");
        assert!(matches!(
            plan_changes(
                &[(file.clone(), supported_condition)],
                &running,
                workspace,
            ),
            HotPlan::Send(messages) if messages.len() == 1
        ));

        let unsupported_condition =
            flow_source.replace("model.visible", "model.visible && ready()");
        assert!(matches!(
            plan_changes(
                &[(file, unsupported_condition)],
                &running,
                workspace,
            ),
            HotPlan::Rebuild(reason) if reason.contains("expresión fuera del subconjunto")
        ));

        let old_expression = r#"fn x() { ui::view!(Column { key: "root",
            Text { key: "label", text: "old" }
            Text { key: "count", text: { model.count } }
        }) }"#;
        let new_expression = old_expression.replace(
            "text: \"old\"",
            "text: { format!(\"valor={}\", model.count + 1) }",
        );
        assert!(matches!(
            classify(old_expression, &new_expression),
            Change::OnlyViews(_)
        ));

        let unsupported_expression =
            old_expression.replace("text: \"old\"", "text: { String::from(\"no\") }");
        assert!(matches!(
            classify(old_expression, &unsupported_expression),
            Change::NeedsRebuild(reason) if reason.contains("expresión fuera del subconjunto")
        ));

        let unsupported_format = old_expression.replace(
            "text: \"old\"",
            "text: { format!(\"valor={:x}\", model.count) }",
        );
        assert!(matches!(
            classify(old_expression, &unsupported_format),
            Change::NeedsRebuild(reason) if reason.contains("expresión fuera del subconjunto")
        ));
    }

    #[test]
    fn expresiones_hot_solo_usan_rutas_compiladas_en_su_scope() {
        let old = r#"fn x() { ui::view!(Column { key: "root",
            for it in model.items, key = it.id {
                Text { key: "name", text: { it.nombre.clone() } }
            }
        }) }"#;
        let uppercase = old.replace("it.nombre.clone()", "it.nombre.to_uppercase()");
        assert!(matches!(classify(old, &uppercase), Change::OnlyViews(_)));

        let new_route = old.replace("it.nombre.clone()", "it.otro.to_uppercase()");
        assert!(matches!(
            classify(old, &new_route),
            Change::NeedsRebuild(reason)
                if reason.contains("ruta no registrada en el binario: it.otro")
        ));

        let captured = r#"fn x() { ui::view!(Text { key: "title", text: { titulo.clone() } }) }"#;
        let captured_hot = captured.replace("titulo.clone()", "titulo.to_uppercase()");
        assert!(matches!(
            classify(captured, &captured_hot),
            Change::OnlyViews(_)
        ));
        let captured_new_route = captured.replace("titulo.clone()", "otro_texto.to_uppercase()");
        assert!(matches!(
            classify(captured, &captured_new_route),
            Change::NeedsRebuild(reason)
                if reason.contains("ruta no registrada en el binario: otro_texto")
        ));
    }

    #[test]
    fn expresiones_unsupported_se_comparan_por_identidad_estable() {
        let old = r#"fn x() { ui::view!(Column { key: "screen"
            for it in model.rows, key = it.id {
                Row { key: "row"
                    Fila { key: "component", nombre: { it.nombre.clone() } }
                }
            }
        }) }"#;
        let added_literal = old.replace(
            r#"key: "screen""#,
            r#"key: "screen" Text { key: "title", text: "Filas" }"#,
        );
        let workspace = Path::new("/tmp/work");
        let file = workspace.join("src/main.rs");
        let running = BTreeMap::from([(file.clone(), old.to_owned())]);

        assert!(matches!(
            plan_changes(&[(file.clone(), added_literal)], &running, workspace),
            HotPlan::Send(messages)
                if matches!(messages.as_slice(), [HotMessage::View { .. }])
        ));

        let changed_unsupported = old.replace("it.nombre.clone()", "it.nombre.to_owned()");
        assert!(matches!(
            classify(old, &changed_unsupported),
            Change::NeedsRebuild(reason)
                if reason.contains("expresión fuera del subconjunto")
                    && reason.contains("nombre")
        ));

        let changed_supported = old.replace("it.nombre.clone()", r#""Nombre hot""#);
        assert!(matches!(
            classify(old, &changed_supported),
            Change::OnlyViews(_)
        ));
        assert!(matches!(
            plan_changes(
                &[(file.clone(), changed_supported)],
                &running,
                workspace
            ),
            HotPlan::Send(messages)
                if matches!(messages.as_slice(), [HotMessage::View { .. }])
        ));

        let copied_expression = old.replace(
            r#"Fila { key: "component", nombre: { it.nombre.clone() } }"#,
            r#"Fila { key: "component", nombre: { it.nombre.clone() } }
                    Fila { key: "copy", nombre: { it.nombre.clone() } }"#,
        );
        assert!(
            matches!(classify(old, &copied_expression), Change::OnlyViews(_)),
            "{:?}",
            classify(old, &copied_expression)
        );

        let old_unsupported = old.replace("it.nombre.clone()", "it.nombre.to_owned()");
        let reparented_expression = old_unsupported.replace(
            r#"Row { key: "row"
                    Fila { key: "component", nombre: { it.nombre.to_owned() } }
                }"#,
            r#"Row { key: "row"
                    Column { key: "nested"
                        Fila { key: "component", nombre: { it.nombre.to_owned() } }
                    }
                }"#,
        );
        assert!(matches!(
            classify(&old_unsupported, &reparented_expression),
            Change::NeedsRebuild(reason)
                if reason.contains("expresión fuera del subconjunto")
                    && reason.contains("component")
        ));
    }

    #[test]
    fn outside_edit_rebuild() {
        assert!(matches!(
            classify(A, &A.replace("fn x", "fn y")),
            Change::NeedsRebuild(_)
        ));
    }
    #[test]
    fn ordinal_growth_rebuild() {
        assert!(matches!(
            classify(
                A,
                &format!("{A} fn y() {{ view!(Column {{ key: \"two\" }}) }}")
            ),
            Change::NeedsRebuild(_)
        ));
    }
    #[test]
    fn invalid_view_reports_error() {
        let b = A.replace("key: \"root\"", "bad: \"root\"");
        assert!(matches!(classify(A, &b), Change::ViewError { .. }));
    }
    #[test]
    fn comment_and_whitespace_ignored() {
        assert_eq!(
            classify(
                "fn f(){view!(Column{key:\"x\"})}",
                "fn f ( ) { /*c*/ view! ( Column { key : \"x\" } ) }"
            ),
            Change::Unchanged
        );
    }
    #[test]
    fn framing_and_reply() {
        assert_eq!(
            encode_view_message("a.rs:1:2", "IR"),
            b"VIEW a.rs:1:2 2\nIR"
        );
        assert_eq!(
            encode_protocol_message("sesion", 3, 8, b"VIEW x 2\nIR"),
            b"NUI 2 sesion 3 8\nVIEW x 2\nIR"
        );
        assert_eq!(
            parse_protocol_reply("NUI_REPLY 2 sesion 3 9 OK x 1 0 0 0\n").unwrap(),
            ProtocolReply {
                session: "sesion".into(),
                generation: 3,
                baseline: 9,
                payload: "OK x 1 0 0 0".into()
            }
        );
        assert!(
            parse_protocol_reply("NUI_REPLY 1 sesion 3 9 OK\n")
                .unwrap_err()
                .contains("protocolo hot incompatible")
        );
        let reply = parse_reply("OK a.rs:1:2 3 1 0 2\n").unwrap();
        assert_eq!(
            reply,
            Reply::Ok {
                id: "a.rs:1:2".into(),
                changed: 3,
                added: 1,
                removed: 0,
                reordered: 2
            }
        );
        assert_eq!(
            parse_reply("OK a.rs:1:2 0 0 0 0\n").unwrap(),
            Reply::Ok {
                id: "a.rs:1:2".into(),
                changed: 0,
                added: 0,
                removed: 0,
                reordered: 0
            }
        );
        assert_eq!(
            parse_reply("REBUILD x unsupported").unwrap(),
            Reply::Rebuild {
                id: "x".into(),
                reason: "unsupported".into()
            }
        );
    }

    #[test]
    fn clasifica_metodos_casts_indices_tuplas_match_y_format_nombrado() {
        for expression in [
            "it.nombre.clone()",
            "titulo.clone()",
            "modelo_raiz.mensaje.get()",
            "nombre.to_uppercase().trim()",
            "items.len()",
            "maybe.unwrap_or(\"x\")",
            "count.abs().min(10).max(1)",
            "2.4f64",
            "count as f32",
            "pair.0",
            "items[index]",
            "match state { State::Ready => \"ok\", _ => \"?\" }",
            "format!(\"{name} {:.2} {:>5} {:?}\", n, width, flag, name = titulo)",
        ] {
            if expression == "2.4f64" {
                assert!(
                    hot_expression_rebuild_reason(expression)
                        .is_some_and(|reason| reason.contains("sufijo"))
                );
            } else {
                assert_eq!(
                    hot_expression_rebuild_reason(expression),
                    None,
                    "{expression}"
                );
            }
        }
    }

    #[test]
    fn clasificador_explica_construcciones_no_admitidas() {
        for (expression, fragment) in [
            ("value.delete()", "método `.delete()`"),
            ("make_value()", "llamadas a funciones"),
            ("match state { State::Ready => 1 }", "requiere un brazo `_`"),
            ("value as String", "tipo numérico primitivo"),
        ] {
            assert!(
                hot_expression_rebuild_reason(expression)
                    .is_some_and(|reason| reason.contains(fragment)),
                "{expression}"
            );
        }
    }

    #[test]
    fn diagnosticos_tienen_framing_utf8_recorte_y_clear() {
        let error = "prop inválida";
        assert_eq!(
            encode_error_message(error),
            [
                format!("ERROR {}\n", error.len()).as_bytes(),
                error.as_bytes()
            ]
            .concat()
        );
        assert_eq!(CLEAR_MESSAGE, b"CLEAR\n");

        let mut cargo = String::new();
        for line in 1..=30 {
            cargo.push_str(&format!(
                "error[E{line:04}]: fallo\n --> src/lib.rs:{line}:4\n"
            ));
        }
        let selected = relevant_cargo_errors(&cargo);
        assert!(selected.lines().count() <= 15);
        assert!(selected.contains("error[E0001]"));
        assert!(!selected.contains("error[E0016]"));
        assert!(selected.contains("src/lib.rs:1:4"));
    }

    #[test]
    fn extrae_error_rustc_de_cargo_y_de_wrappers_cargo_ndk() {
        let cargo = "Compiling app v0.1.0\nerror[E0369]: cannot add `{integer}` to `Arc<Producto>`\n --> src/ui.rs:105:18\n    |\n105 |     producto + 1\n    |     -------- ^ - {integer}\n    |     |\n    |     Arc<Producto>\n    |\nhelp: consider dereferencing\nFor more information about this error, try `rustc --explain E0369`.\nerror: could not compile `app` (bin \"app\") due to 1 previous error\n";
        let ndk_stdout = "cargo ndk -t arm64-v8a -o /private/tmp/app/jniLibs build\n[cargo-ndk] building target arm64-v8a\n";
        let ndk_stderr = "\n[cargo-ndk] cargo build failed\nexit status: 101\n";
        let actual =
            relevant_cargo_errors(&cargo_output(&format!("{ndk_stdout}{cargo}"), ndk_stderr));
        assert!(actual.contains("error[E0369]: cannot add `{integer}` to `Arc<Producto>`"));
        assert!(actual.contains("--> src/ui.rs:105:18"));
        assert!(actual.contains("Arc<Producto>"));
        assert!(!actual.contains("cargo ndk -t"));
        assert!(!actual.contains("could not compile"));
        assert!(actual.lines().count() <= 15);
    }

    #[test]
    fn identidades_sensibles_de_los_fuentes_y_trama_save() {
        let workspace = Path::new("/ws");
        let source = r#"
            fn login(ui: &mut Ui) {
                view!(ui => Column {
                    key: "login",
                    TextField { key: "usuario", text: bind(m.usuario), secure: false }
                    TextField { key: "clave", text: bind(m.clave), secure: true }
                    if m.visible {
                        TextArea { key: "codigo", text: bind(m.codigo), sensitive: true }
                    } else {
                        TextField { key: "suelto", sensitive: true }
                    }
                });
            }
        "#;
        let sources = BTreeMap::from([(PathBuf::from("/ws/src/ui.rs"), source.to_string())]);
        let id = view_id("src/ui.rs", &find_views(source).unwrap()[0]);
        let scan = sensitive_scan(&sources, &sources, &[], workspace);
        assert!(scan.is_complete(), "{:?}", scan.reasons);
        assert_eq!(
            scan.identities,
            [format!("{id}:m.clave"), format!("{id}:m.codigo")]
        );
        let payload = scan.identities.join("\n");
        assert_eq!(
            encode_save_message(&scan),
            format!("SAVE {}\n{payload}", payload.len()).into_bytes()
        );
        // Solo un análisis completo y sin hallazgos usa la forma antigua.
        assert_eq!(encode_save_message(&SensitiveScan::default()), b"SAVE\n");
    }

    // ---- P058: un análisis incompleto nunca equivale a «sin campos sensibles».

    const BUENO: &str = r#"fn pantalla() { view!(ui => Column { key: "r", TextField { key: "c", text: bind(m.clave), secure: true } }); }"#;
    const NORMAL: &str = r#"fn pantalla() { view!(ui => Column { key: "r", TextField { key: "c", text: bind(m.clave) } }); }"#;

    fn scan_of(
        current: &[(&str, &str)],
        previous: &[(&str, &str)],
        unreadable: &[&str],
    ) -> SensitiveScan {
        let map = |items: &[(&str, &str)]| -> BTreeMap<PathBuf, String> {
            items
                .iter()
                .map(|(path, source)| (PathBuf::from(format!("/ws/{path}")), (*source).to_owned()))
                .collect()
        };
        let unreadable: Vec<PathBuf> = unreadable
            .iter()
            .map(|path| PathBuf::from(format!("/ws/{path}")))
            .collect();
        sensitive_scan(&map(current), &map(previous), &unreadable, Path::new("/ws"))
    }

    fn assert_unverified(scan: &SensitiveScan, prefix: &str) {
        assert!(!scan.is_complete(), "debía quedar sin verificar");
        assert!(
            scan.unresolved.iter().any(|candidate| candidate == prefix),
            "falta el alcance {prefix:?} en {:?}",
            scan.unresolved
        );
        assert!(!scan.reasons.is_empty());
        let wire = String::from_utf8(encode_save_message(scan)).unwrap();
        assert_ne!(wire, "SAVE\n", "nunca un SAVE normal");
        assert!(wire.contains(&format!("*{prefix}")), "{wire}");
    }

    #[test]
    fn p058_el_analisis_correcto_se_distingue_del_fallido() {
        let sin_hallazgos = scan_of(&[("src/ui.rs", NORMAL)], &[("src/ui.rs", NORMAL)], &[]);
        assert!(sin_hallazgos.is_complete() && sin_hallazgos.identities.is_empty());
        assert_eq!(encode_save_message(&sin_hallazgos), b"SAVE\n");
        let con_hallazgos = scan_of(&[("src/ui.rs", BUENO)], &[("src/ui.rs", BUENO)], &[]);
        assert!(con_hallazgos.is_complete() && con_hallazgos.identities.len() == 1);
    }

    #[test]
    fn p058_sintaxis_rota_con_secure_o_sensitive_queda_sin_verificar() {
        for rota in [
            format!("{BUENO} }}}}"),
            BUENO.replace("secure: true", "sensitive: true") + " ]",
            "fn pantalla() { view!(ui => Column { key: \"r\", TextField { secure: tr".to_owned(),
            BUENO[..BUENO.len() / 2].to_owned(),
        ] {
            let scan = scan_of(&[("src/ui.rs", &rota)], &[("src/ui.rs", NORMAL)], &[]);
            assert_unverified(&scan, "src/ui.rs:");
            assert!(scan.identities.is_empty());
        }
    }

    #[test]
    fn p058_archivo_ilegible_o_desaparecido_queda_sin_verificar() {
        let scan = scan_of(&[], &[("src/ui.rs", NORMAL)], &["src/ui.rs"]);
        assert_unverified(&scan, "src/ui.rs:");
        let scan = scan_of(
            &[("src/otro.rs", "fn x() {}")],
            &[("src/ui.rs", NORMAL)],
            &[],
        );
        assert_unverified(&scan, "src/ui.rs:");
        // Un archivo sin vistas que desaparece no afecta a nadie.
        let scan = scan_of(
            &[("src/ui.rs", NORMAL)],
            &[("src/ui.rs", NORMAL), ("src/util.rs", "fn x() {}")],
            &[],
        );
        assert!(scan.is_complete());
    }

    #[test]
    fn p058_vista_con_dsl_invalido_excluye_solo_esa_vista() {
        let source = r#"
            fn a() { view!(ui => Column { key: "a", TextField { key: "u", text: bind(m.usuario) } }); }
            fn b() { view!(ui => TextField { key: "c", text: bind(m.clave), secure: true, ??? }); }
        "#;
        let scan = scan_of(&[("src/ui.rs", source)], &[("src/ui.rs", source)], &[]);
        assert_eq!(scan.unresolved, ["src/ui.rs:ui::b#view0:"]);
        // La vista vecina `a` conserva su estado.
        assert!(
            !scan
                .unresolved
                .iter()
                .any(|prefix| "src/ui.rs:ui::a#view0:x".starts_with(prefix.as_str()))
        );
        let anidado = r#"fn a() { fn b() { view!(ui => TextField { key: "c", text: bind(m.c), secure: true, ??? }); } }"#;
        let scan = scan_of(&[("src/ui.rs", anidado)], &[], &[]);
        assert_eq!(scan.unresolved, ["src/ui.rs:ui::a::b#view0:"]);
    }

    #[test]
    fn p058_identidad_de_linea_columna_duplicada_o_con_estructura_nueva() {
        // impl genérico: identidad `legacy:linea:columna`, inestable ante ediciones.
        let generico = r#"impl<T> P<T> { fn v(&self) { view!(ui => TextField { key: "c", text: bind(m.c), secure: true }); } }"#;
        let scan = scan_of(&[("src/ui.rs", generico)], &[("src/ui.rs", generico)], &[]);
        assert_unverified(&scan, "src/ui.rs:legacy:");
        // Dos vistas con la misma identidad estructural.
        let duplicado = r#"
            impl A { fn v(&self) { view!(ui => TextField { key: "c", text: bind(m.c), secure: true }); } }
            impl A { fn v(&self) { view!(ui => TextField { key: "d", text: bind(m.d) }); } }
        "#;
        let scan = scan_of(&[("src/ui.rs", duplicado)], &[], &[]);
        assert_unverified(&scan, "src/ui.rs:");
        // Se agregó una vista delante: `#view0` ya no es la misma vista.
        let antes = r#"fn p() { view!(ui => TextField { key: "a", text: bind(m.a) }); view!(ui => TextField { key: "b", text: bind(m.b) }); }"#;
        let despues = r#"fn p() { view!(ui => TextField { key: "a", text: bind(m.a), secure: true }); view!(ui => TextField { key: "n", text: bind(m.n) }); view!(ui => TextField { key: "b", text: bind(m.b) }); }"#;
        let scan = scan_of(&[("src/ui.rs", despues)], &[("src/ui.rs", antes)], &[]);
        assert_unverified(&scan, "src/ui.rs:");
        // El mismo marcado sin cambio estructural se resuelve con precisión.
        let marcado = antes.replace(r#"text: bind(m.a)"#, "text: bind(m.a), secure: true");
        let scan = scan_of(&[("src/ui.rs", &marcado)], &[("src/ui.rs", antes)], &[]);
        assert!(scan.is_complete(), "{:?}", scan.reasons);
        assert_eq!(scan.identities.len(), 1);
    }

    #[test]
    fn p058_archivo_cortado_antes_de_nombrar_las_vistas_queda_sin_verificar() {
        let previo = scan_of(
            &[("src/ui.rs", "fn pantalla() { vi")],
            &[("src/ui.rs", NORMAL)],
            &[],
        );
        assert_unverified(&previo, "src/ui.rs:");
        // Sin vistas antes, o con un archivo que sigue siendo Rust válido, no hay nada que excluir.
        assert!(scan_of(&[("src/ui.rs", "fn pantalla() { vi")], &[], &[]).is_complete());
        assert!(
            scan_of(
                &[("src/ui.rs", "fn pantalla() {}")],
                &[("src/ui.rs", NORMAL)],
                &[]
            )
            .is_complete()
        );
    }

    #[test]
    fn p058_un_archivo_igual_al_del_proceso_vivo_y_sin_campos_sensibles_no_se_reanaliza() {
        // Idéntico al compilado y sin `secure`: no hay nada nuevo que proteger.
        let scan = scan_of(&[("src/ui.rs", NORMAL)], &[("src/ui.rs", NORMAL)], &[]);
        assert!(scan.is_complete() && scan.identities.is_empty());
        // El mismo archivo, si cambió, sí se interpreta.
        let roto = format!("{NORMAL} }}");
        assert_unverified(
            &scan_of(&[("src/ui.rs", &roto)], &[("src/ui.rs", NORMAL)], &[]),
            "src/ui.rs:",
        );
        // Con campos sensibles se interpreta siempre, aunque no haya cambiado.
        let scan = scan_of(&[("src/ui.rs", BUENO)], &[("src/ui.rs", BUENO)], &[]);
        assert_eq!(scan.identities.len(), 1);
    }

    #[test]
    fn p058_view_dentro_de_otra_macro_no_es_invisible() {
        let oculto = r#"fn p() { let v = vec![view!(ui => TextField { key: "c", text: bind(m.c), secure: true })]; }"#;
        assert_unverified(&scan_of(&[("src/ui.rs", oculto)], &[], &[]), "src/ui.rs:");
        let anidado = r#"fn p() { outer! { { inner(view!(ui => TextField { key: "c", text: bind(m.c) })) } } }"#;
        assert_unverified(&scan_of(&[("src/ui.rs", anidado)], &[], &[]), "src/ui.rs:");
    }

    #[test]
    fn p058_un_error_en_otro_archivo_no_afecta_al_editor_valido() {
        let scan = scan_of(
            &[("src/ui.rs", BUENO), ("src/roto.rs", "fn view( {")],
            &[("src/ui.rs", BUENO), ("src/roto.rs", "fn view() {}")],
            &[],
        );
        assert_eq!(scan.unresolved, ["src/roto.rs:"]);
        assert_eq!(scan.identities.len(), 1, "el editor válido sigue protegido");
        // Un archivo roto que nunca mencionó vistas ni campos sensibles se ignora.
        let scan = scan_of(
            &[("src/ui.rs", BUENO), ("src/roto.rs", "fn x( {")],
            &[],
            &[],
        );
        assert!(scan.is_complete());
    }

    #[test]
    fn p058_alcances_se_normalizan_y_el_total_prevalece() {
        let mut scan = SensitiveScan::default();
        scan.unresolve("src/a.rs:".into(), "a");
        scan.unresolve("src/a.rs:f#view0:".into(), "b");
        scan.normalize();
        assert_eq!(
            scan.unresolved,
            ["src/a.rs:"],
            "el prefijo general absorbe al particular"
        );
        scan.unresolve(String::new(), "c");
        scan.normalize();
        assert_eq!(scan.unresolved, [""]);
        let total = SensitiveScan::total("no se pudo leer el proyecto");
        assert_eq!(encode_save_message(&total), b"SAVE 1\n*");
    }

    #[test]
    fn p058_una_identidad_no_transmisible_cae_al_alcance_total() {
        let scan = scan_of(&[("*raro/ui.rs", BUENO)], &[], &[]);
        assert_eq!(scan.unresolved, [""]);
    }

    #[test]
    fn marcar_un_campo_sensible_es_un_cambio_hot() {
        let before = r#"fn ui() { view!(TextField { key: "c", text: bind(m.c) }); }"#;
        let after =
            r#"fn ui() { view!(TextField { key: "c", text: bind(m.c), sensitive: true }); }"#;
        assert!(matches!(classify(before, after), Change::OnlyViews(_)));
    }
}
