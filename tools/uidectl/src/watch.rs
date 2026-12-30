//! Vigilancia de archivos de `nui dev`.
//!
//! El sistema avisa que algo cambió (FSEvents en macOS; sondeo en el resto) y
//! entonces se compara el árbol: solo se releen los archivos cuyos metadatos
//! cambiaron. Un aviso nunca decide nada por sí mismo; la verdad es el árbol.
//!
//! Cuándo se actúa:
//!
//! - Lo que ya puede aplicarse en caliente espera [`SETTLE`] sin cambios.
//! - Lo dudoso (pediría recompilar, no se interpreta, falta o no se puede leer)
//!   espera [`DOUBT`]: suele ser un guardado a medias.
//! - Una ráfaga sin pausas no bloquea: hay un máximo para cada caso.
//!
//! Qué archivos cuentan se decide con pruebas, no solo por el nombre: la lista
//! de dependencias que escribe Cargo y las menciones en los fuentes. Un nombre
//! de archivo temporal no basta para ignorar algo que participa en la app.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Pausa sin cambios antes de aplicar algo que ya es aplicable en caliente.
pub(crate) const SETTLE: Duration = Duration::from_millis(20);
/// Espera máxima de lo aplicable mientras el archivo sigue cambiando.
pub(crate) const SETTLE_LIMIT: Duration = Duration::from_millis(150);
/// Pausa sin cambios antes de dar por definitivo algo dudoso. Un guardado por
/// partes con el disco ocupado puede detenerse más de 250 ms, y recompilar por un
/// archivo incompleto cuesta segundos y reinicia la app.
pub(crate) const DOUBT: Duration = Duration::from_millis(500);
/// Espera máxima de lo dudoso mientras el archivo sigue cambiando.
pub(crate) const DOUBT_LIMIT: Duration = Duration::from_secs(10);
/// Vuelta mínima del bucle: atiende la interrupción y al proceso hijo.
const TICK: Duration = Duration::from_millis(250);
/// Comparación de respaldo del árbol cuando hay avisos del sistema.
const SAFETY_SCAN: Duration = Duration::from_secs(3);
/// Un archivo modificado hace menos que esto se relee aunque sus metadatos no
/// cambien: hay sistemas de archivos con fechas de pocos milisegundos.
const RACY: Duration = Duration::from_millis(100);

/// Archivos relevantes: ruta → (fecha, tamaño, hash y contenido de los fuentes).
pub(crate) type Snapshot = BTreeMap<PathBuf, FileStamp>;

/// Marca de un archivo para detectar cambios.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileStamp {
    pub(crate) modified: SystemTime,
    pub(crate) len: u64,
    pub(crate) content_hash: u64,
    /// Contenido de los `.rs` y `.toml`; vacío en el resto.
    pub(crate) contents: Arc<[u8]>,
}

impl FileStamp {
    fn same_content(&self, other: &Self) -> bool {
        self.len == other.len
            && self.content_hash == other.content_hash
            && self.contents == other.contents
    }
}

/// Estado del árbol vigilado en un instante.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Tree {
    pub(crate) files: Snapshot,
    /// Archivos o carpetas que están pero no se pudieron leer, con el motivo.
    pub(crate) unreadable: BTreeMap<PathBuf, String>,
}

impl Tree {
    /// Texto de un fuente. `None` si no está, no se lee o no es UTF-8.
    pub(crate) fn text(&self, path: &Path) -> Option<&str> {
        self.files
            .get(path)
            .and_then(|stamp| std::str::from_utf8(&stamp.contents).ok())
    }

    /// ¿Algún fuente o manifiesto nombra este archivo?
    ///
    /// `mod nombre` para un `.rs`; el nombre completo para cualquier otro.
    fn mentions(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            return true;
        };
        let module = (path.extension() == Some(OsStr::new("rs")))
            .then(|| match path.file_stem().and_then(OsStr::to_str) {
                Some("mod") => path.parent()?.file_name()?.to_str(),
                stem => stem,
            })
            .flatten();
        self.files
            .iter()
            .filter(|(other, stamp)| other.as_path() != path && !stamp.contents.is_empty())
            .filter_map(|(_, stamp)| std::str::from_utf8(&stamp.contents).ok())
            .any(|text| names(text, name) || module.is_some_and(|module| declares(text, module)))
    }
}

/// ¿El texto nombra un archivo? `foto.png` no aparece en `mifoto.png`, y un
/// nombre sin extensión (`4913`) solo cuenta como ruta entre comillas.
pub(crate) fn names(text: &str, name: &str) -> bool {
    let word = |c: char| c == '_' || c == '-' || c.is_alphanumeric();
    let edge = |c: char| matches!(c, '"' | '\'' | '/' | '\\');
    !name.is_empty()
        && text.match_indices(name).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + name.len()..].chars().next();
            let around = [before, after];
            if name.contains('.') {
                !around.into_iter().flatten().any(word)
            } else {
                around.into_iter().all(|c| c.is_some_and(edge))
            }
        })
}

/// ¿El texto contiene `mod nombre` como palabra completa?
fn declares(text: &str, module: &str) -> bool {
    let word = |c: char| c == '_' || c.is_alphanumeric();
    text.match_indices(module).any(|(at, _)| {
        let before = text[..at].trim_end_matches("r#");
        let after = &text[at + module.len()..];
        !after.starts_with(word)
            && before.ends_with(char::is_whitespace)
            && before
                .trim_end()
                .strip_suffix("mod")
                .is_some_and(|rest| !rest.ends_with(word))
    })
}

/// Entradas que se vigilan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatchFilter {
    All,
    AndroidInputs,
}

/// Metadatos que identifican una versión de un archivo sin leerlo.
#[cfg(unix)]
type MetaKey = (u64, u64, u64, i64, i64, i64, i64);
#[cfg(windows)]
type MetaKey = (u64, u64, u64, i64, i64);
#[cfg(not(any(windows, unix)))]
type MetaKey = ();

/// `None` donde los metadatos no alcanzan para descartar una lectura.
fn meta_key(_path: &Path, meta: &fs::Metadata) -> Option<MetaKey> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((
            meta.dev(),
            meta.ino(),
            meta.size(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        ))
    }
    #[cfg(windows)]
    {
        let info = crate::win::file_info(_path)?;
        Some((info.volume, info.index, meta.len(), info.change, info.write))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        None
    }
}

/// Metadatos de la última lectura, y si alcanzan para no repetirla.
type Known = HashMap<PathBuf, (MetaKey, bool)>;

/// Lector del árbol. Recuerda la última lectura para no repetirla.
pub(crate) struct Reader {
    roots: Vec<PathBuf>,
    excluded: PathBuf,
    filter: WatchFilter,
    /// Archivos que Cargo declaró como entradas y el filtro no reconocería.
    linked: BTreeSet<PathBuf>,
    known: Known,
    last: Rc<Tree>,
    /// Archivos leídos desde el principio (diagnóstico y pruebas).
    pub(crate) reads: usize,
}

struct Walk<'a> {
    excluded: &'a Path,
    filter: WatchFilter,
    linked: &'a BTreeSet<PathBuf>,
    previous: Option<(&'a Known, &'a Tree)>,
    known: Known,
    tree: Tree,
    reads: usize,
}

impl Reader {
    pub(crate) fn new(roots: &[PathBuf], target_directory: &Path, filter: WatchFilter) -> Self {
        Self {
            roots: roots.to_vec(),
            excluded: normalize_watch_path(target_directory),
            filter,
            linked: BTreeSet::new(),
            known: HashMap::new(),
            last: Rc::new(Tree::default()),
            reads: 0,
        }
    }

    /// Lee solo lo que cambió desde la lectura anterior.
    pub(crate) fn scan(&mut self) -> Result<Rc<Tree>, String> {
        let last = Rc::clone(&self.last);
        let Walk {
            known, tree, reads, ..
        } = self.walk(Some((&self.known, &last)))?;
        self.reads += reads;
        self.known = known;
        if tree != *last {
            self.last = Rc::new(tree);
        }
        Ok(Rc::clone(&self.last))
    }

    /// Lee todo del disco, sin reutilizar nada.
    pub(crate) fn fresh(&self) -> Result<Tree, String> {
        self.walk(None).map(|walk| walk.tree)
    }

    fn walk<'a>(&'a self, previous: Option<(&'a Known, &'a Tree)>) -> Result<Walk<'a>, String> {
        let mut walk = Walk {
            excluded: &self.excluded,
            filter: self.filter,
            linked: &self.linked,
            previous,
            known: HashMap::new(),
            tree: Tree::default(),
            reads: 0,
        };
        for root in &self.roots {
            let meta = fs::symlink_metadata(root)
                .map_err(|e| format!("no se pudo vigilar '{}': {e}", root.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "la ruta a vigilar '{}' es un symlink; no se sigue para evitar \
                     loops.",
                    root.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "la ruta a vigilar '{}' no es un directorio.",
                    root.display()
                ));
            }
            walk.enter(&normalize_watch_path(root), true, false);
        }
        Ok(walk)
    }
}

fn is_in_scope(path: &Path, filter: WatchFilter, linked: &BTreeSet<PathBuf>) -> bool {
    filter == WatchFilter::All || is_android_input_file(path) || linked.contains(path)
}

impl Walk<'_> {
    /// Recorre sin seguir symlinks y agrega archivos relevantes.
    ///
    /// `is_root` evita que un proyecto llamado `target` (o `.git`) quede excluido
    /// por nombre: los filtros de nombre aplican solo a hijos. La exclusión por
    /// ruta exacta del directorio de Cargo sí aplica también a la raíz.
    fn enter(&mut self, path: &Path, is_root: bool, in_android: bool) {
        if path == self.excluded {
            return;
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            // Desaparecer entre el listado y la lectura es parte de un guardado.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => return self.unreadable(path, &error),
        };
        if meta.file_type().is_symlink() {
            return;
        }
        if meta.is_dir() {
            let name = path.file_name().unwrap_or_else(|| OsStr::new(""));
            if !is_root
                && (is_skipped_dir_name(name, in_android)
                    || (self.filter == WatchFilter::AndroidInputs
                        && is_android_generated_dir(name)))
            {
                return;
            }
            let child_in_android = enters_android(name, in_android);
            match fs::read_dir(path) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        self.enter(&entry.path(), false, child_in_android);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    self.unreadable(path, &error);
                    // Lo que había dentro sigue estando: no se da por borrado.
                    if let Some((_, tree)) = self.previous {
                        let kept = tree
                            .files
                            .iter()
                            .filter(|(file, _)| file.starts_with(path))
                            .map(|(file, stamp)| (file.clone(), stamp.clone()));
                        self.tree.files.extend(kept);
                    }
                }
            }
        } else if meta.is_file() && is_in_scope(path, self.filter, self.linked) {
            self.file(path, &meta);
        }
    }

    fn unreadable(&mut self, path: &Path, error: &std::io::Error) {
        self.tree
            .unreadable
            .insert(path.to_path_buf(), error.to_string());
    }

    fn file(&mut self, path: &Path, meta: &fs::Metadata) {
        let key = meta_key(path, meta);
        if let Some(key) = key
            && let Some((known, tree)) = self.previous
            && known.get(path) == Some(&(key, true))
            && let Some(stamp) = tree.files.get(path)
        {
            self.tree.files.insert(path.to_path_buf(), stamp.clone());
            self.known.insert(path.to_path_buf(), (key, true));
            return;
        }
        self.reads += 1;
        match read_stable(path) {
            Ok((meta, contents)) => {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                if let Some(key) = meta_key(path, &meta) {
                    let trusted = SystemTime::now()
                        .duration_since(modified)
                        .is_ok_and(|age| age > RACY);
                    self.known.insert(path.to_path_buf(), (key, trusted));
                }
                let text = matches!(
                    path.extension().and_then(OsStr::to_str),
                    Some("rs" | "toml")
                );
                self.tree.files.insert(
                    path.to_path_buf(),
                    FileStamp {
                        modified,
                        len: contents.len() as u64,
                        content_hash: content_hash(&contents),
                        contents: if text {
                            Arc::from(contents)
                        } else {
                            Arc::from([])
                        },
                    },
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => self.unreadable(path, &error),
        }
    }
}

/// Lee un archivo y comprueba que no cambió durante la lectura. Si no se queda
/// quieto devuelve lo último leído: el cambio siguiente llega con otro aviso.
fn read_stable(path: &Path) -> std::io::Result<(fs::Metadata, Vec<u8>)> {
    let mut attempt = 0;
    loop {
        let mut file = fs::File::open(path)?;
        let before = file.metadata()?;
        let mut contents = Vec::with_capacity(before.len() as usize);
        file.read_to_end(&mut contents)?;
        let after = file.metadata()?;
        attempt += 1;
        let quiet = before.len() == after.len()
            && after.len() == contents.len() as u64
            && before.modified().ok() == after.modified().ok();
        if quiet || attempt == 3 {
            return Ok((after, contents));
        }
    }
}

fn content_hash(contents: &[u8]) -> u64 {
    // FNV-1a estable y suficiente para detectar escrituras iguales en tamaño
    // cuando el filesystem conserva la resolución de mtime.
    contents.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

/// Normaliza una ruta para comparar/excluir de forma consistente sin shell.
///
/// Si existe, usa `canonicalize`. Si todavía no existe (p. ej. el target dir
/// antes del primer build), canonicaliza su padre cuando sea posible y conserva
/// el nombre final.
pub(crate) fn normalize_watch_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = crate::paths::canonicalize(path) {
        return canonical;
    }
    if let Some(parent) = path.parent()
        && let Ok(parent) = crate::paths::canonicalize(parent)
        && let Some(name) = path.file_name()
    {
        return parent.join(name);
    }
    path.to_path_buf()
}

/// ¿El directorio entra (o continúa) bajo el scaffold `android/`?
pub(crate) fn enters_android(name: &OsStr, already_in_android: bool) -> bool {
    already_in_android || name.to_str() == Some("android")
}

/// Filtro puro de directorios que no se vigilan.
///
/// `build` solo se excluye debajo de un ancestro `android/` (scaffold Android).
pub(crate) fn is_skipped_dir_name(name: &OsStr, in_android: bool) -> bool {
    if matches!(
        name.to_str(),
        Some("target") | Some(".git") | Some(".gradle") | Some("jniLibs")
    ) {
        return true;
    }
    in_android && name.to_str() == Some("build")
}

pub(crate) fn is_android_generated_dir(name: &OsStr) -> bool {
    matches!(
        name.to_str(),
        Some("target" | ".gradle" | ".cxx" | "build" | "jniLibs")
    )
}

pub(crate) fn is_android_input_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "Cargo.toml")
        || path.extension().is_some_and(|ext| ext == "rs")
        || path
            .components()
            .any(|component| component.as_os_str() == "assets")
}

/// Archivos cuya versión cambió entre dos árboles.
///
/// `touched` cuenta también los que solo cambiaron de fecha: volver a guardar
/// sin cambios es la forma de reintentar una compilación fallida.
pub(crate) fn changes(before: &Tree, after: &Tree, touched: bool) -> BTreeSet<PathBuf> {
    let differs = |path: &PathBuf| {
        if before.unreadable.contains_key(path) != after.unreadable.contains_key(path) {
            return true;
        }
        match (before.files.get(path), after.files.get(path)) {
            (Some(old), Some(new)) => {
                !old.same_content(new) || (touched && old.modified != new.modified)
            }
            // Un archivo que no se puede leer conserva su última versión conocida.
            (Some(_), None) => !after.unreadable.contains_key(path),
            (None, Some(_)) => true,
            (None, None) => false,
        }
    };
    [&before.files, &after.files]
        .into_iter()
        .flat_map(BTreeMap::keys)
        .chain(before.unreadable.keys())
        .chain(after.unreadable.keys())
        .filter(|path| differs(path))
        .cloned()
        .collect()
}

/// Lee la lista de dependencias que Cargo deja junto al binario (`<bin>.d`):
/// fuentes, `include_*!` y lo que declaren los `build.rs`.
pub(crate) fn parse_dep_info(text: &str) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    for line in text.lines() {
        let Some((_, dependencies)) = line.split_once(": ") else {
            continue;
        };
        let mut current = String::new();
        let mut chars = dependencies.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&' ') => {
                    current.push(' ');
                    chars.next();
                }
                ' ' if !current.is_empty() => {
                    paths.insert(PathBuf::from(std::mem::take(&mut current)));
                }
                ' ' => {}
                c => current.push(c),
            }
        }
        if !current.is_empty() {
            paths.insert(PathBuf::from(current));
        }
    }
    paths
}

/// Papel de un archivo vigilado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Puede cambiar la app: se procesa.
    Input,
    /// No participa. El motivo se muestra una vez.
    Ignored(&'static str),
}

const TOOL_DIR: &str = "carpeta de herramientas";
const TEMP_DIR: &str = "carpeta temporal";
const NOT_COMPILED: &str = "documentación o configuración de herramientas";
const NOT_LINKED: &str = "ningún módulo lo declara todavía";
const NOT_USED: &str = "ningún fuente lo nombra; la app lo leerá la próxima vez que lo cargue";

/// Decide si un archivo participa en la app.
///
/// `linked` es la lista de Cargo de la última compilación correcta y
/// `mentioned` responde si algún fuente o manifiesto lo nombra. Con cualquiera
/// de las dos pruebas a favor el archivo cuenta, se llame como se llame.
pub(crate) fn role(
    path: &Path,
    roots: &[PathBuf],
    linked: Option<&BTreeSet<PathBuf>>,
    mentioned: impl Fn(&Path) -> bool,
) -> Role {
    if linked.is_some_and(|linked| {
        path.ancestors()
            .take_while(|dir| !roots.iter().any(|root| root == dir))
            .any(|dir| linked.contains(dir))
    }) {
        return Role::Input;
    }
    let relative = roots
        .iter()
        .filter_map(|root| path.strip_prefix(root).ok())
        .min_by_key(|relative| relative.components().count())
        .unwrap_or(path);
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
    if matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "build.rs" | "rust-toolchain" | "rust-toolchain.toml"
    ) || relative.starts_with(".cargo")
    {
        return Role::Input;
    }
    let dirs = relative
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|component| component.as_os_str().to_str())
        .find_map(ignored_dir);
    let reason = dirs.or_else(|| temporary_name(name)).or_else(|| {
        // Sin una compilación correcta no hay forma de saber qué está enlazado.
        linked?;
        if tool_file(name) {
            Some(NOT_COMPILED)
        } else if path.extension() == Some(OsStr::new("rs")) {
            Some(NOT_LINKED)
        } else if relative.starts_with("assets") && !is_image_name(name) {
            Some(NOT_USED)
        } else {
            None
        }
    });
    match reason {
        Some(reason) if !mentioned(path) => Role::Ignored(reason),
        _ => Role::Input,
    }
}

fn ignored_dir(name: &str) -> Option<&'static str> {
    if matches!(name, "__pycache__" | "node_modules") || (name.starts_with('.') && name.len() > 1) {
        Some(TOOL_DIR)
    } else if name.ends_with(".tmp") || name.ends_with(".temp") || name.ends_with('~') {
        Some(TEMP_DIR)
    } else {
        None
    }
}

/// Nombres que usan los editores y las herramientas para archivos de paso.
pub(crate) fn temporary_name(name: &str) -> Option<&'static str> {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini") || name.starts_with("._") {
        Some("metadatos del sistema")
    } else if name.starts_with(".#")
        || (name.len() > 2 && name.starts_with('#') && name.ends_with('#'))
    {
        Some("temporal de Emacs")
    } else if name == "4913"
        || (name.starts_with('.')
            && matches!(extension.as_bytes(), [b's', b'w', b'a'..=b'p' | b'x'])
            && name.len() > 4)
    {
        Some("temporal de Vim")
    } else if name.contains("___jb_") {
        Some("temporal de un IDE de JetBrains")
    } else if name.ends_with(".vsctmp") {
        Some("temporal de VS Code")
    } else if name.ends_with('~') || matches!(extension, "bak" | "bk" | "orig" | "rej") {
        Some("copia de respaldo")
    } else if name.starts_with("~$")
        || name.starts_with(".~lock.")
        || (matches!(extension, "lock" | "lck" | "pid") && name != "Cargo.lock")
    {
        Some("archivo de bloqueo")
    } else if matches!(extension, "tmp" | "temp" | "part" | "crdownload" | "swp")
        || name.contains(".tmp.")
        || name.starts_with(".tmp")
        || name.starts_with(".goutputstream-")
        || (name.strip_prefix(".!"))
            .is_some_and(|rest| rest.split_once('!').is_some_and(|(pid, _)| digits(pid)))
        || (name.len() == 9
            && name.starts_with("sed")
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    {
        Some("archivo temporal")
    } else if extension == "log" {
        Some("registro")
    } else if ["-wal", "-shm", "-journal"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        Some("base de datos en uso")
    } else {
        None
    }
}

fn tool_file(name: &str) -> bool {
    matches!(
        name,
        ".gitignore"
            | ".gitattributes"
            | ".gitmodules"
            | ".editorconfig"
            | ".rustfmt.toml"
            | "rustfmt.toml"
            | ".clippy.toml"
            | "clippy.toml"
    ) || name.starts_with("LICENSE")
        || matches!(name.rsplit_once('.'), Some((_, "md" | "markdown" | "adoc")))
}

/// Formatos que la app sabe reemplazar en caliente.
pub(crate) fn is_image_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
        )
    })
}

/// Decide cuándo actuar, a partir de los instantes que recibe.
#[derive(Debug, Default)]
pub(crate) struct Gate {
    first: Option<Instant>,
    last: Option<Instant>,
    /// Primer cambio desde el último intento.
    burst: Option<Instant>,
    doubtful: bool,
}

impl Gate {
    /// Hubo un cambio nuevo.
    pub(crate) fn touch(&mut self, at: Instant) {
        self.first.get_or_insert(at);
        self.burst.get_or_insert(at);
        self.last = Some(self.last.map_or(at, |last| last.max(at)));
        self.doubtful = false;
    }

    /// El último intento no se pudo aplicar todavía.
    pub(crate) fn doubt(&mut self) {
        self.burst = None;
        self.doubtful = true;
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn first(&self) -> Option<Instant> {
        self.first
    }

    /// `Some(true)` si el contenido ya es definitivo; `Some(false)` si solo
    /// puede aplicarse lo que no ofrezca dudas.
    pub(crate) fn ready(&self, now: Instant) -> Option<bool> {
        let past = |from: Instant| now.saturating_duration_since(from);
        let (first, last) = (self.first?, self.last?);
        if debounce_ready(past(last), DOUBT) || debounce_ready(past(first), DOUBT_LIMIT) {
            return Some(true);
        }
        let burst = self.burst?;
        let quick = debounce_ready(past(last), SETTLE) || debounce_ready(past(burst), SETTLE_LIMIT);
        (quick && !self.doubtful).then_some(false)
    }

    /// Próximo instante en que [`Gate::ready`] puede cambiar.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        let settled = (last + DOUBT).min(first + DOUBT_LIMIT);
        Some(match self.burst {
            Some(burst) if !self.doubtful => settled.min((last + SETTLE).min(burst + SETTLE_LIMIT)),
            _ => settled,
        })
    }
}

/// ¿Pasó la espera? Función pura con tiempo inyectado.
pub(crate) fn debounce_ready(changed_for: Duration, debounce: Duration) -> bool {
    changed_for >= debounce
}

/// Qué hizo la sesión con un intento.
pub(crate) enum Answer {
    /// La app ya refleja todo lo observado.
    Done,
    /// Todavía no: puede ser un guardado a medias.
    Later,
    /// No se aplicó. Los cambios siguen pendientes hasta que algo los resuelva.
    Kept {
        /// Falló una compilación: volver a guardar sin cambios la reintenta.
        failed_build: bool,
    },
    /// Se compiló y se lanzó este árbol.
    Built {
        compiled: Tree,
        /// Lista de dependencias que dejó Cargo.
        dep_info: Option<PathBuf>,
    },
}

impl From<()> for Answer {
    fn from((): ()) -> Self {
        Self::Done
    }
}

/// Un intento de llevar los cambios a la app.
#[derive(Debug, PartialEq)]
pub(crate) struct Attempt {
    pub(crate) changed: Vec<PathBuf>,
    pub(crate) detected_at: Option<Instant>,
    pub(crate) settled: bool,
    pub(crate) reverted: bool,
}

/// Estado de la vigilancia, sin acceso a disco ni reloj propio.
pub(crate) struct Session {
    roots: Vec<PathBuf>,
    /// Lo que la app refleja.
    app: Tree,
    /// Lo último observado.
    seen: Rc<Tree>,
    linked: Option<BTreeSet<PathBuf>>,
    gate: Gate,
    touched: BTreeSet<PathBuf>,
    failed_build: bool,
    unresolved: bool,
    roles: std::cell::RefCell<HashMap<PathBuf, Role>>,
    reported: BTreeSet<PathBuf>,
}

impl Session {
    pub(crate) fn new(roots: &[PathBuf], tree: Rc<Tree>) -> Self {
        Self {
            roots: roots
                .iter()
                .map(|root| normalize_watch_path(root))
                .collect(),
            app: (*tree).clone(),
            seen: tree,
            linked: None,
            gate: Gate::default(),
            touched: BTreeSet::new(),
            failed_build: false,
            unresolved: false,
            roles: std::cell::RefCell::default(),
            reported: BTreeSet::new(),
        }
    }

    pub(crate) fn role(&self, path: &Path) -> Role {
        if let Some(role) = self.roles.borrow().get(path) {
            return *role;
        }
        let role = role(path, &self.roots, self.linked.as_ref(), |path| {
            self.seen.mentions(path)
        });
        self.roles.borrow_mut().insert(path.to_path_buf(), role);
        role
    }

    fn relevant(&self, paths: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        paths
            .into_iter()
            .filter(|path| self.role(path) == Role::Input)
            .collect()
    }

    /// Registra un árbol nuevo. Devuelve lo ignorado que falta informar.
    pub(crate) fn observe(&mut self, tree: Rc<Tree>, at: Instant) -> Vec<(PathBuf, &'static str)> {
        if Rc::ptr_eq(&tree, &self.seen) {
            return Vec::new();
        }
        let paths = changes(&self.seen, &tree, self.failed_build);
        // Lo que nombran los fuentes puede haber cambiado.
        if paths.iter().any(|path| {
            matches!(
                path.extension().and_then(OsStr::to_str),
                Some("rs" | "toml")
            )
        }) {
            self.roles.borrow_mut().clear();
        }
        self.seen = tree;
        let mut ignored = Vec::new();
        for path in paths {
            match self.role(&path) {
                Role::Input => {
                    self.touched.insert(path);
                    self.gate.touch(at);
                }
                Role::Ignored(reason) => ignored.push((path, reason)),
            }
        }
        ignored
            .into_iter()
            .filter(|(path, reason)| self.first_report(path, reason))
            .collect()
    }

    /// Informa una vez por archivo, y una por carpeta si el nombre es de paso:
    /// los temporales de cada guardado suelen llamarse distinto.
    pub(crate) fn first_report(&mut self, path: &Path, reason: &str) -> bool {
        let key = if matches!(reason, NOT_LINKED | NOT_USED | NOT_COMPILED) {
            path.to_path_buf()
        } else {
            path.parent().unwrap_or(path).join(reason)
        };
        self.reported.insert(key)
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.gate.deadline()
    }

    /// Intento que corresponde ahora, si hay alguno.
    pub(crate) fn next(&mut self, now: Instant) -> Option<Attempt> {
        let settled = self.gate.ready(now)?;
        let mut changed = self.relevant(changes(&self.app, &self.seen, false));
        let reverted = changed.is_empty();
        if self.unresolved {
            // Un fuente que volvió a su versión anterior también se revisa: la
            // app puede mostrar un error o tener aplicada la del medio.
            changed.extend(
                self.touched
                    .iter()
                    .filter(|path| path.extension() == Some(OsStr::new("rs")))
                    .filter(|path| {
                        self.app.files.contains_key(*path) && self.seen.files.contains_key(*path)
                    })
                    .cloned(),
            );
        } else if reverted {
            self.gate.clear();
            self.touched.clear();
            return None;
        }
        Some(Attempt {
            reverted,
            changed: changed.into_iter().collect(),
            detected_at: self.gate.first(),
            settled,
        })
    }

    pub(crate) fn seen(&self) -> &Rc<Tree> {
        &self.seen
    }

    /// Incorpora el resultado de un intento sobre lo observado.
    pub(crate) fn answer(&mut self, answer: Answer) {
        match answer {
            Answer::Later => {
                self.unresolved = true;
                return self.gate.doubt();
            }
            Answer::Done => {
                self.app = self.reflected(&self.seen);
                self.failed_build = false;
                self.unresolved = false;
            }
            Answer::Kept { failed_build } => {
                self.failed_build |= failed_build;
                self.unresolved = true;
            }
            Answer::Built { compiled, dep_info } => {
                // Un build.rs que no declara qué mira se ejecuta ante cualquier
                // cambio: la lista de Cargo no alcanza para descartar nada.
                let opaque_script = compiled.files.iter().any(|(path, _)| {
                    path.file_name() == Some(OsStr::new("build.rs"))
                        && self.roots.iter().any(|root| path.parent() == Some(root))
                        && !compiled
                            .text(path)
                            .is_some_and(|text| text.contains("rerun-if"))
                });
                self.app = compiled;
                self.failed_build = false;
                self.unresolved = false;
                self.linked = dep_info
                    .filter(|_| !opaque_script)
                    .and_then(|path| fs::read_to_string(path).ok())
                    .map(|text| {
                        parse_dep_info(&text)
                            .iter()
                            .map(|path| normalize_watch_path(path))
                            .collect::<BTreeSet<_>>()
                    })
                    .filter(|linked| !linked.is_empty());
                self.roles.borrow_mut().clear();
            }
        }
        self.gate.clear();
        self.touched.clear();
    }

    /// Da por aplicadas unas versiones sin que cuenten como un cambio.
    fn absorb(&mut self, files: Vec<(PathBuf, FileStamp)>) {
        let seen = Rc::make_mut(&mut self.seen);
        for (path, stamp) in files {
            seen.files.insert(path.clone(), stamp.clone());
            self.app.files.insert(path, stamp);
        }
    }

    /// Tras compilar, deja pendiente solo lo que difiere de lo compilado.
    fn rebase(&mut self, now: Instant) {
        if self
            .relevant(changes(&self.app, &self.seen, false))
            .is_empty()
        {
            self.gate.clear();
            self.touched.clear();
        } else if self.gate.first().is_none() {
            self.gate.touch(now);
        }
    }

    /// Lo que no se puede leer no se aplicó: se conserva la versión anterior.
    fn reflected(&self, seen: &Tree) -> Tree {
        let mut tree = seen.clone();
        for path in seen.unreadable.keys() {
            if let Some(stamp) = self.app.files.get(path) {
                tree.files.insert(path.clone(), stamp.clone());
            }
        }
        tree
    }
}

/// Resultado de un paso del watcher.
pub(crate) enum WatchStep<'a> {
    /// Resolver una edición detectada por el watcher.
    Build {
        /// Archivos que la app todavía no refleja.
        changed: Vec<PathBuf>,
        /// Momento en que se detectó el primer cambio del ciclo.
        detected_at: Option<Instant>,
        /// El contenido es definitivo. Si no lo es, solo se aplica lo que no
        /// ofrezca dudas y el resto se responde con [`Answer::Later`].
        settled: bool,
        /// Los archivos volvieron a la versión que la app ya tiene.
        reverted: bool,
        /// Contenido observado.
        files: &'a Tree,
        /// Archivos que Cargo incorporó en la última compilación correcta.
        linked: Option<&'a BTreeSet<PathBuf>>,
        /// Para releer todo del disco al compilar.
        reader: &'a Reader,
    },
    /// Tick periódico (reap de procesos hijos, sin recompilar).
    Poll,
}

/// Bucle común de watch sobre todos los archivos.
pub(crate) fn watch<F, A>(
    roots: &[PathBuf],
    target_directory: &Path,
    mut step: F,
) -> Result<(), String>
where
    F: FnMut(WatchStep<'_>) -> Result<A, String>,
    A: Into<Answer>,
{
    watch_filtered(roots, target_directory, WatchFilter::All, &mut step)
}

pub(crate) fn watch_filtered<F, A>(
    roots: &[PathBuf],
    target_directory: &Path,
    filter: WatchFilter,
    step: &mut F,
) -> Result<(), String>
where
    F: FnMut(WatchStep<'_>) -> Result<A, String>,
    A: Into<Answer>,
{
    watch_until(
        roots,
        target_directory,
        filter,
        step,
        crate::dev::interrupted,
    )
}

fn watch_until<F, A>(
    roots: &[PathBuf],
    target_directory: &Path,
    filter: WatchFilter,
    step: &mut F,
    stop: impl Fn() -> bool,
) -> Result<(), String>
where
    F: FnMut(WatchStep<'_>) -> Result<A, String>,
    A: Into<Answer>,
{
    // Antes de la primera lectura: así no queda un hueco entre las dos.
    let notices = Notices::start(roots, target_directory);
    let mut reader = Reader::new(roots, target_directory, filter);
    let mut session = Session::new(roots, reader.scan()?);
    let mut next = Some(Attempt {
        changed: Vec::new(),
        detected_at: None,
        settled: true,
        reverted: false,
    });
    let mut scanned = Instant::now();
    let mut problem = None;
    loop {
        if stop() {
            return Ok(());
        }
        let _ = step(WatchStep::Poll)?;
        if let Some(attempt) = next.take() {
            let files = Rc::clone(session.seen());
            let answer = step(WatchStep::Build {
                changed: attempt.changed,
                detected_at: attempt.detected_at,
                settled: attempt.settled,
                reverted: attempt.reverted,
                files: &files,
                linked: session.linked.as_ref(),
                reader: &reader,
            })?
            .into();
            let built = matches!(answer, Answer::Built { .. });
            let failed = matches!(answer, Answer::Kept { failed_build: true });
            session.answer(answer);
            if built || failed {
                adopt(&mut session, &mut reader, built);
                scanned = Instant::now();
            }
        }

        let now = Instant::now();
        let wait = session
            .deadline()
            .map_or(TICK, |at| at.saturating_duration_since(now).min(TICK));
        let hint = notices.wait(wait);
        let relevant = hint.everything
            || hint.paths.iter().any(|path| match session.role(path) {
                Role::Input => true,
                Role::Ignored(reason) => {
                    if session.first_report(path, reason) {
                        report_ignored(path, reason, roots);
                    }
                    false
                }
            });
        if relevant || scanned.elapsed() >= SAFETY_SCAN {
            scanned = Instant::now();
            match reader.scan() {
                Ok(tree) => {
                    problem = None;
                    // Lo que llegó mientras se atendía otro cambio cuenta desde
                    // ahora: puede no haber terminado.
                    let at = hint.at.map_or(scanned, |at| at.max(now));
                    for (path, reason) in session.observe(tree, at) {
                        report_ignored(&path, reason, roots);
                    }
                }
                // La carpeta puede volver: un proyecto en un disco externo o un
                // cambio de rama. La app sigue como estaba.
                Err(error) => {
                    if problem.as_ref() != Some(&error) {
                        eprintln!("[nui] {error}; se conserva la app y se reintentará");
                        problem = Some(error);
                    }
                    std::thread::sleep(TICK);
                    continue;
                }
            }
        }
        next = session.next(Instant::now());
    }
}

/// Punto de partida después de compilar: lo que cambió mientras tanto queda
/// pendiente, salvo lo que escribió el propio Cargo.
fn adopt(session: &mut Session, reader: &mut Reader, built: bool) {
    let linked = session.linked.clone().unwrap_or_default();
    let known = std::mem::replace(&mut reader.linked, linked);
    let Ok(tree) = reader.scan() else { return };
    let own: Vec<_> = tree
        .files
        .iter()
        .filter(|(path, _)| {
            // Archivos que recién ahora se sabe que participan.
            let new = !is_in_scope(path, reader.filter, &known);
            new || path.file_name() == Some(OsStr::new("Cargo.lock"))
        })
        .map(|(path, stamp)| (path.clone(), stamp.clone()))
        .collect();
    session.absorb(own);
    let _ = session.observe(tree, Instant::now());
    if built {
        session.rebase(Instant::now());
    }
}

fn report_ignored(path: &Path, reason: &str, roots: &[PathBuf]) {
    let shown = roots
        .iter()
        .find_map(|root| path.strip_prefix(normalize_watch_path(root)).ok())
        .unwrap_or(path);
    println!("[nui] sin efecto en la app: {} ({reason})", shown.display());
}

/// Aviso de que algo cambió.
#[derive(Debug, Default)]
struct Hint {
    /// Cuándo llegó el primero.
    at: Option<Instant>,
    paths: Vec<PathBuf>,
    /// No se sabe qué cambió: hay que comparar todo.
    everything: bool,
}

/// Fuente de avisos.
enum Notices {
    #[cfg(target_os = "macos")]
    System(crate::fs_events::Stream),
    /// Sin avisos del sistema: comparar cada tanto. Solo se leen metadatos.
    Polling,
}

impl Notices {
    fn start(roots: &[PathBuf], target_directory: &Path) -> Self {
        #[cfg(target_os = "macos")]
        {
            let roots: Vec<_> = roots
                .iter()
                .map(|root| normalize_watch_path(root))
                .collect();
            let excluded = normalize_watch_path(target_directory);
            let skipped_roots = roots.clone();
            let skip = move |path: &Path| {
                path.starts_with(&excluded)
                    || skipped_roots
                        .iter()
                        .filter_map(|root| path.strip_prefix(root).ok())
                        .any(|relative| {
                            let mut in_android = false;
                            relative
                                .parent()
                                .into_iter()
                                .flat_map(Path::components)
                                .any(|dir| {
                                    let name = dir.as_os_str();
                                    let skipped = is_skipped_dir_name(name, in_android);
                                    in_android = enters_android(name, in_android);
                                    skipped
                                })
                        })
            };
            if let Some(stream) = crate::fs_events::Stream::start(&roots, skip) {
                return Self::System(stream);
            }
        }
        let _ = (roots, target_directory);
        Self::Polling
    }

    fn wait(&self, timeout: Duration) -> Hint {
        match self {
            #[cfg(target_os = "macos")]
            Self::System(stream) => {
                let (at, paths, everything) = stream.wait(timeout);
                Hint {
                    at,
                    paths,
                    everything,
                }
            }
            Self::Polling => {
                std::thread::sleep(timeout);
                Hint {
                    everything: true,
                    ..Hint::default()
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "watch/tests.rs"]
mod tests;
