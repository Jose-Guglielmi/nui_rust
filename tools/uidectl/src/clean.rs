//! `nui clean`: recupera espacio de compilaciones anteriores.
//!
//! La regla es una lista de permitidos, no de excluidos: solo se borra lo que
//! se reconoce como salida intermedia de Cargo, Gradle o `nui` dentro del
//! proyecto. Todo lo demás se conserva y, si está en una carpeta de
//! compilación, se informa.
//!
//! - No se borra nada fuera de la raíz del proyecto ni en otro disco.
//! - Los enlaces simbólicos no se siguen ni se borran.
//! - Se conservan claves, certificados, bases de datos, el estado de `nui dev`
//!   y los archivos release terminados (ejecutable, `.app`, APK y AAB).
//! - Una carpeta en uso se omite: se toman los bloqueos de Cargo durante todo
//!   el borrado y se revisan los procesos que la nombran.
//! - Se borra archivo por archivo y se vuelve a comprobar cada ruta justo antes.
//!   Queda la carrera residual de `std` (sin `openat`) si otro programa
//!   reemplaza una carpeta por un enlace en ese instante.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::metadata::PackageMetadata;
use crate::output;

/// Carpetas intermedias de un perfil de Cargo.
const CARGO_DIRS: &[&str] = &["build", "deps", "examples", "incremental", ".fingerprint"];

/// Carpetas intermedias de `android/app/build`.
const GRADLE_APP_DIRS: &[&str] = &[
    "generated",
    "intermediates",
    "kotlin",
    "kspCaches",
    "tmp",
    "outputs/apk/debug",
    "outputs/logs",
];

/// Carpetas intermedias de `android/build`.
const GRADLE_ROOT_DIRS: &[&str] = &["generated", "intermediates", "kotlin", "reports", "tmp"];

/// Extensiones que nunca se borran, estén donde estén.
const PROTECTED_EXTENSIONS: &[&str] = &[
    "jks",
    "keystore",
    "p12",
    "pfx",
    "pem",
    "key",
    "cer",
    "crt",
    "der",
    "mobileprovision",
    "provisionprofile",
    "db",
    "sqlite",
    "sqlite3",
    "env",
];

/// Datos del proyecto que no salen de su carpeta.
pub struct Facts {
    /// Raíz canónica del proyecto.
    pub root: PathBuf,
    /// Directorio de compilación según Cargo.
    pub target: PathBuf,
    /// ¿El workspace tiene otros paquetes que comparten `target`?
    pub shared: bool,
    /// Paquete.
    pub package: String,
    /// Binarios.
    pub bins: Vec<String>,
    /// Biblioteca.
    pub lib: Option<String>,
    /// Líneas de comando de los procesos en marcha.
    pub processes: Vec<String>,
}

/// Algo que se puede borrar.
#[derive(Debug)]
pub struct Item {
    /// Ruta absoluta (archivo o carpeta).
    pub path: PathBuf,
    /// Ruta relativa al proyecto, para mostrar.
    pub label: String,
    /// Espacio en disco que ocupa.
    pub bytes: u64,
}

/// Algo que se conserva y por qué.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Ruta para mostrar.
    pub label: String,
    /// Motivo.
    pub reason: String,
}

/// Alcance de la limpieza. Mientras exista, retiene los bloqueos de Cargo.
#[derive(Debug)]
pub struct Plan {
    /// Raíz canónica.
    pub root: PathBuf,
    /// Qué se borraría.
    pub items: Vec<Item>,
    /// Qué se conserva.
    pub skipped: Vec<Skipped>,
    /// Espacio recuperable. Un archivo con otro enlace físico conservado no
    /// cuenta: borrarlo no libera nada.
    pub recoverable: u64,
    locks: Vec<File>,
}

/// Resultado del borrado.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Archivos borrados.
    pub files: usize,
    /// Espacio liberado.
    pub freed: u64,
    /// Rutas conservadas dentro de lo borrado (claves, enlaces simbólicos).
    pub kept: Vec<PathBuf>,
    /// Errores; el resto se borró igual.
    pub errors: Vec<String>,
}

/// Reúne los datos del proyecto. La lista de procesos es imprescindible: sin
/// ella no se puede saber si algo está en uso.
pub fn facts(root: &Path, metadata: &PackageMetadata) -> Result<Facts, String> {
    let root = crate::paths::canonicalize(root)
        .map_err(|e| format!("no se pudo abrir la carpeta '{}': {e}", root.display()))?;
    let workspace = crate::paths::canonicalize(&metadata.workspace_root)
        .unwrap_or_else(|_| metadata.workspace_root.clone());
    Ok(Facts {
        shared: workspace != root || metadata.workspace_members > 1,
        root,
        target: metadata.target_directory.clone(),
        package: metadata.name.clone(),
        bins: metadata.bins.clone(),
        lib: metadata.lib_target.clone(),
        processes: running_processes()?,
    })
}

/// Líneas de comando de los procesos en marcha.
fn running_processes() -> Result<Vec<String>, String> {
    let (tool, mut command) = process_list_command();
    let output = command.output().map_err(|e| {
        format!("no se pudo comprobar si hay compilaciones en marcha (`{tool}`): {e}")
    })?;
    let processes: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    // Siempre hay procesos: una lista vacía es un fallo, no «nada en uso».
    if !output.status.success() || processes.is_empty() {
        return Err(format!(
            "no se pudo comprobar si hay compilaciones en marcha (`{tool}` falló); no se borra nada."
        ));
    }
    Ok(processes)
}

#[cfg(not(windows))]
fn process_list_command() -> (&'static str, Command) {
    let mut command = Command::new("ps");
    command.args(["-A", "-o", "command="]);
    ("ps", command)
}

/// Windows no trae `ps`. Cada línea es `ejecutable<TAB>línea de comando`. Los
/// procesos de otros usuarios pueden no informar ninguno de los dos: queda el
/// nombre.
#[cfg(windows)]
fn process_list_command() -> (&'static str, Command) {
    const SCRIPT: &str = "$ErrorActionPreference='Stop';\
        [Console]::OutputEncoding=New-Object Text.UTF8Encoding $false;\
        Get-CimInstance Win32_Process | ForEach-Object {\
        $e=$_.ExecutablePath; if(-not $e){$e=$_.Name};\
        ($e+\"`t\"+$_.CommandLine) -replace '[\\r\\n]+',' ' }";
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut command =
        Command::new(Path::new(&root).join("System32/WindowsPowerShell/v1.0/powershell.exe"));
    command.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]);
    ("powershell", command)
}

/// Calcula el alcance sin borrar nada.
pub fn plan(facts: &Facts) -> Result<Plan, String> {
    let root = &facts.root;
    if facts.package == "engine"
        || facts.package == "ui"
        || root.join("engine/Cargo.toml").is_file()
    {
        return Err(
            "esta carpeta es el motor NUI, no una aplicación; `nui clean` no la toca.".to_string(),
        );
    }
    if root.parent().is_none() || crate::env::home().is_some_and(|home| home == *root) {
        return Err(format!(
            "'{}' no es una carpeta de proyecto.",
            root.display()
        ));
    }
    let mut plan = Plan {
        root: root.clone(),
        items: Vec::new(),
        skipped: Vec::new(),
        recoverable: 0,
        locks: Vec::new(),
    };
    let mut paths = Vec::new();
    plan_cargo(facts, &mut plan, &mut paths);
    plan_android(facts, &mut plan, &mut paths);

    let mut usage = Usage::default();
    for path in paths {
        let before = usage.allocated;
        usage.add(&path);
        let bytes = usage.allocated - before;
        plan.items.push(Item {
            label: label(root, &path),
            path,
            bytes,
        });
    }
    plan.recoverable = usage.recoverable();
    Ok(plan)
}

fn plan_cargo(facts: &Facts, plan: &mut Plan, paths: &mut Vec<PathBuf>) {
    let shown = label(&facts.root, &facts.target);
    let mut skip = |reason: &str| {
        plan.skipped.push(Skipped {
            label: shown.clone(),
            reason: reason.to_string(),
        });
    };
    let Some(target) = real_dir(&facts.target) else {
        if fs::symlink_metadata(&facts.target).is_ok() {
            skip("es un enlace simbólico o no es una carpeta");
        }
        return;
    };
    if !target.starts_with(&facts.root) || target == facts.root {
        return skip("está fuera del proyecto y puede ser compartida");
    }
    if facts.shared {
        return skip("la comparten varios paquetes del workspace");
    }
    if !target.join("CACHEDIR.TAG").is_file() && !target.join(".rustc_info.json").is_file() {
        return skip("no parece una carpeta creada por Cargo");
    }
    let _ = skip;

    for entry in entries(&target) {
        let name = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match name.as_str() {
            "CACHEDIR.TAG" | ".rustc_info.json" => {}
            "debug" | "release" => plan_profile(facts, &entry, plan, paths),
            "nui" => {
                for child in entries(&entry) {
                    if child.file_name() == Some(OsStr::new("icons")) && real_dir(&child).is_some()
                    {
                        paths.push(child);
                    } else {
                        plan.keep(&child, "estado de `nui dev`");
                    }
                }
            }
            _ => {
                let profiles: Vec<PathBuf> = ["debug", "release"]
                    .iter()
                    .map(|profile| entry.join(profile))
                    .filter(|profile| profile.join(".fingerprint").is_dir())
                    .collect();
                if real_dir(&entry).is_none() || profiles.is_empty() {
                    plan.keep(&entry, "no se reconoce como compilación");
                    continue;
                }
                for profile in profiles {
                    plan_profile(facts, &profile, plan, paths);
                }
            }
        }
    }
}

/// `target/<perfil>` o `target/<triple>/<perfil>`.
fn plan_profile(facts: &Facts, dir: &Path, plan: &mut Plan, paths: &mut Vec<PathBuf>) {
    if real_dir(dir).is_none() {
        return plan.keep(dir, "es un enlace simbólico o no es una carpeta");
    }
    if in_use(facts, dir) {
        return plan.keep(dir, "la está usando una app o una compilación en marcha");
    }
    match lock_profile(dir) {
        Ok(locks) => plan.locks.extend(locks),
        Err(reason) => return plan.keep(dir, &reason),
    }
    let release = dir.file_name() == Some(OsStr::new("release"));
    for entry in entries(dir) {
        let name = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if name.starts_with(".cargo") && name.ends_with("lock") {
            continue;
        }
        if CARGO_DIRS.contains(&name.as_str()) && real_dir(&entry).is_some() {
            paths.push(entry);
        } else if is_final_artifact(facts, &entry, &name) {
            if release {
                plan.keep(&entry, "archivo release terminado");
            } else {
                paths.push(entry);
            }
        } else {
            plan.keep(&entry, "no se reconoce como compilación");
        }
    }
}

/// ¿Es el ejecutable, la biblioteca o la `.app` de este proyecto?
fn is_final_artifact(facts: &Facts, path: &Path, name: &str) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return name == format!("{}.app", facts.package) && path.join("Contents/MacOS").is_dir();
    }
    if !meta.is_file() {
        return false;
    }
    let bin = facts
        .bins
        .iter()
        .any(|bin| name == bin || name == format!("{bin}.d") || name == format!("{bin}.exe"));
    let lib = facts.lib.as_ref().is_some_and(|lib| {
        ["a", "d", "dll", "dylib", "rlib", "rmeta", "so"]
            .iter()
            .any(|extension| name == format!("lib{lib}.{extension}"))
    });
    bin || lib
}

fn plan_android(facts: &Facts, plan: &mut Plan, paths: &mut Vec<PathBuf>) {
    let android = facts.root.join("android");
    if fs::symlink_metadata(&android).is_err() {
        return;
    }
    if real_dir(&android).is_none() {
        return plan.keep(&android, "es un enlace simbólico o no es una carpeta");
    }
    let found = [
        android.join("app/build"),
        android.join("build"),
        android.join(".gradle"),
        android.join("app/src/main/jniLibs"),
    ]
    .into_iter()
    .filter(|dir| fs::symlink_metadata(dir).is_ok())
    .collect::<Vec<_>>();
    if !found.is_empty() && in_use(facts, &android) {
        return plan.keep(&android, "la está usando una compilación en marcha");
    }
    for dir in found {
        if real_dir(&dir).is_none() {
            plan.keep(&dir, "es un enlace simbólico o no es una carpeta");
        } else if dir.ends_with("app/build") {
            known_children(&dir, GRADLE_APP_DIRS, plan, paths);
        } else if dir.ends_with("jniLibs") {
            plan_jni_libs(facts, &dir, plan, paths);
        } else if dir.ends_with(".gradle") {
            if dir.join("buildOutputCleanup").is_dir() {
                paths.push(dir);
            } else {
                plan.keep(&dir, "no se reconoce como compilación");
            }
        } else {
            known_children(&dir, GRADLE_ROOT_DIRS, plan, paths);
        }
    }
}

/// Agrega las subcarpetas conocidas de una salida de Gradle e informa el resto.
fn known_children(dir: &Path, known: &[&str], plan: &mut Plan, paths: &mut Vec<PathBuf>) {
    for entry in entries(dir) {
        let name = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if name == "outputs" && real_dir(&entry).is_some() {
            let nested: Vec<PathBuf> = known
                .iter()
                .filter(|path| path.starts_with("outputs/"))
                .map(|path| dir.join(path))
                .filter(|path| real_dir(path).is_some())
                .collect();
            for kind in entries(&entry) {
                if nested.contains(&kind) {
                    continue;
                }
                for output in entries(&kind) {
                    if !nested.contains(&output) {
                        plan.keep(&output, "archivo release terminado o salida propia");
                    }
                }
            }
            paths.extend(nested);
        } else if known.contains(&name.as_str()) && real_dir(&entry).is_some() {
            paths.push(entry);
        } else {
            plan.keep(&entry, "no se reconoce como compilación");
        }
    }
}

/// De `jniLibs/<abi>/` solo se borra la biblioteca de este proyecto.
fn plan_jni_libs(facts: &Facts, dir: &Path, plan: &mut Plan, paths: &mut Vec<PathBuf>) {
    let own = facts.lib.as_ref().map(|lib| format!("lib{lib}.so"));
    for abi in entries(dir) {
        for library in entries(&abi) {
            let regular = fs::symlink_metadata(&library).is_ok_and(|meta| meta.is_file());
            if regular && library.file_name().and_then(OsStr::to_str) == own.as_deref() {
                paths.push(library);
            } else {
                plan.keep(&library, "biblioteca nativa ajena a esta compilación");
            }
        }
    }
}

impl Plan {
    fn keep(&mut self, path: &Path, reason: &str) {
        self.skipped.push(Skipped {
            label: label(&self.root, path),
            reason: reason.to_string(),
        });
    }

    /// Borra lo calculado. Vuelve a comprobar cada ruta antes de tocarla.
    pub fn remove(self) -> Outcome {
        let mut outcome = Outcome::default();
        let mut usage = Usage::default();
        let device = fs::symlink_metadata(&self.root)
            .ok()
            .and_then(|meta| device_at(&self.root, &meta));
        for item in &self.items {
            match fs::symlink_metadata(&item.path) {
                Ok(meta) if meta.is_dir() => {
                    remove_tree(&item.path, &self.root, device, &mut usage, &mut outcome);
                }
                Ok(meta) if meta.is_file() && inside(item.path.parent(), &self.root) => {
                    remove_file(&item.path, &meta, &mut usage, &mut outcome);
                }
                Ok(_) => outcome.kept.push(item.path.clone()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => outcome.errors.push(format!("{}: {e}", item.label)),
            }
        }
        outcome.freed = usage.recoverable();
        drop(self.locks);
        outcome
    }
}

/// ¿`dir` sigue siendo una ruta real (sin enlaces) dentro de `root`?
fn inside(dir: Option<&Path>, root: &Path) -> bool {
    dir.is_some_and(|dir| {
        dir.starts_with(root)
            && crate::paths::canonicalize(dir).is_ok_and(|canonical| canonical == dir)
    })
}

fn remove_tree(
    dir: &Path,
    root: &Path,
    root_device: Option<u64>,
    usage: &mut Usage,
    outcome: &mut Outcome,
) {
    if dir == root || !inside(Some(dir), root) {
        outcome.kept.push(dir.to_path_buf());
        return;
    }
    let same_device = fs::symlink_metadata(dir)
        .is_ok_and(|meta| root_device.is_some() && device_at(dir, &meta) == root_device);
    if !same_device {
        outcome.kept.push(dir.to_path_buf());
        return;
    }
    for entry in entries(dir) {
        match fs::symlink_metadata(&entry) {
            Ok(meta) if meta.is_dir() => remove_tree(&entry, root, root_device, usage, outcome),
            Ok(meta) if meta.is_file() => remove_file(&entry, &meta, usage, outcome),
            Ok(_) => outcome.kept.push(entry),
            Err(_) => {}
        }
    }
    // Solo se va si quedó vacía: `remove_dir` no borra contenido.
    let _ = fs::remove_dir(dir);
}

fn remove_file(path: &Path, meta: &fs::Metadata, usage: &mut Usage, outcome: &mut Outcome) {
    if is_protected(path) {
        outcome.kept.push(path.to_path_buf());
        return;
    }
    let usage_info = usage_at(path, meta);
    match fs::remove_file(path) {
        Ok(()) => {
            outcome.files += 1;
            usage.add_file(usage_info);
        }
        Err(e) => outcome.errors.push(format!("{}: {e}", path.display())),
    }
}

/// Claves, certificados, bases de datos y secretos.
fn is_protected(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    name == ".env"
        || Path::new(&name)
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| PROTECTED_EXTENSIONS.contains(&extension))
}

/// Espacio ocupado, contando una sola vez los enlaces físicos.
#[derive(Default)]
struct Usage {
    allocated: u64,
    /// `(disco, inodo)` → `(enlaces vistos, enlaces totales, bytes)`.
    inodes: HashMap<(u64, u64), (u64, u64, u64)>,
}

impl Usage {
    fn add(&mut self, path: &Path) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if meta.is_dir() {
            for entry in entries(path) {
                self.add(&entry);
            }
        } else if meta.is_file() && !is_protected(path) {
            self.add_file(usage_at(path, &meta));
        }
    }

    fn add_file(&mut self, (id, links, bytes): ((u64, u64), u64, u64)) {
        let entry = self.inodes.entry(id).or_insert((0, links, bytes));
        if entry.0 == 0 {
            self.allocated += bytes;
        }
        entry.0 += 1;
    }

    /// Bytes que se liberan: los de archivos cuyos enlaces se vieron todos.
    fn recoverable(&self) -> u64 {
        self.inodes
            .values()
            .filter(|(seen, links, _)| seen >= links)
            .map(|(_, _, bytes)| bytes)
            .sum()
    }
}

fn device_at(_path: &Path, _meta: &fs::Metadata) -> Option<u64> {
    #[cfg(windows)]
    {
        crate::win::file_info(_path).map(|i| i.volume)
    }
    #[cfg(not(windows))]
    {
        Some(device(_meta))
    }
}
fn usage_at(_path: &Path, meta: &fs::Metadata) -> ((u64, u64), u64, u64) {
    #[cfg(windows)]
    if let Some(i) = crate::win::file_info(_path) {
        return ((i.volume, i.index), i.links, meta.len());
    }
    file_usage(meta)
}

#[cfg(unix)]
fn file_usage(meta: &fs::Metadata) -> ((u64, u64), u64, u64) {
    use std::os::unix::fs::MetadataExt;
    ((meta.dev(), meta.ino()), meta.nlink(), meta.blocks() * 512)
}

#[cfg(not(unix))]
fn file_usage(meta: &fs::Metadata) -> ((u64, u64), u64, u64) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    ((0, NEXT.fetch_add(1, Ordering::Relaxed)), 1, meta.len())
}

#[cfg(unix)]
fn device(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.dev()
}

#[cfg(not(any(windows, unix)))]
fn device(_meta: &fs::Metadata) -> u64 {
    0
}

/// Espacio en disco de un archivo o una carpeta.
pub fn size_of(path: &Path) -> u64 {
    let mut usage = Usage::default();
    usage.add(path);
    usage.allocated
}

/// Entradas ordenadas de una carpeta; vacío si no se puede leer.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// La ruta canónica si `path` es una carpeta real y no un enlace simbólico.
fn real_dir(path: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() {
        return None;
    }
    crate::paths::canonicalize(path).ok()
}

/// Toma los bloqueos con los que Cargo marca un perfil en uso.
fn lock_profile(dir: &Path) -> Result<Vec<File>, String> {
    let mut locks = Vec::new();
    for path in entries(dir) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if !(name.starts_with(".cargo") && name.ends_with("lock")) {
            continue;
        }
        let file = File::options()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("no se pudo comprobar si está en uso: {e}"))?;
        match file.try_lock() {
            Ok(()) => locks.push(file),
            Err(TryLockError::WouldBlock) => {
                return Err("la está usando otra compilación".to_string());
            }
            Err(TryLockError::Error(e)) => {
                return Err(format!("no se pudo comprobar si está en uso: {e}"));
            }
        }
    }
    Ok(locks)
}

/// ¿Algún proceso ejecuta algo de `dir` o compila este proyecto?
fn in_use(facts: &Facts, dir: &Path) -> bool {
    let dir = format!("{}/", dir.display());
    let root = facts.root.display().to_string();
    if cfg!(windows) {
        return facts
            .processes
            .iter()
            .any(|line| windows_process_uses(line, &dir, &root));
    }
    let manifest = format!("{root}/Cargo.toml");
    facts.processes.iter().any(|command| {
        let program = command.split_whitespace().next().unwrap_or_default();
        let program = Path::new(program).file_name().and_then(OsStr::to_str);
        let builder = matches!(
            program,
            Some("cargo" | "cargo-ndk" | "rustc" | "nui" | "java" | "gradle")
        );
        // `nui clean <ruta>` nombra el proyecto sin usarlo.
        let clean = program == Some("nui") && command.split_whitespace().nth(1) == Some("clean");
        command.starts_with(&dir)
            || (builder
                && !clean
                && (command.contains(&dir)
                    || command.contains(&manifest)
                    || command.split(' ').any(|word| word == root)))
    })
}

/// Versión de Windows: las rutas no distinguen mayúsculas, admiten las dos
/// barras y los programas pueden ir entre comillas y terminar en `.exe`.
fn windows_process_uses(line: &str, dir: &str, root: &str) -> bool {
    let plain = |text: &str| text.to_lowercase().replace('\\', "/").replace("//?/", "");
    let (line, dir, root) = (plain(line), plain(dir), plain(root));
    // Sin tabulación, el ejecutable es la primera palabra.
    let (executable, command) = line
        .split_once('\t')
        .unwrap_or_else(|| (line.split_whitespace().next().unwrap_or_default(), &line));
    let program = executable.rsplit('/').next().unwrap_or_default();
    let program = program.strip_suffix(".exe").unwrap_or(program);
    let builder = matches!(
        program,
        "cargo" | "cargo-ndk" | "rustc" | "nui" | "java" | "gradle"
    );
    let arguments = match command.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').map_or("", |(_, rest)| rest),
        None => command.split_once(' ').map_or("", |(_, rest)| rest),
    };
    // `nui clean <ruta>` nombra el proyecto sin usarlo.
    let clean = program == "nui" && arguments.split_whitespace().next() == Some("clean");
    let names_root = command.match_indices(root.as_str()).any(|(at, _)| {
        let edge = |c: Option<char>| c.is_none_or(|c| c.is_whitespace() || c == '"');
        edge(command[..at].chars().next_back()) && edge(command[at + root.len()..].chars().next())
    });
    executable.starts_with(&dir)
        || (builder
            && !clean
            && (command.contains(&dir)
                || command.contains(&format!("{root}/cargo.toml"))
                || names_root))
}

/// Ruta relativa al proyecto, o absoluta si está afuera. Siempre con `/`, que
/// es lo que espera [`group`].
fn label(root: &Path, path: &Path) -> String {
    let label = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    if cfg!(windows) {
        label.replace('\\', "/")
    } else {
        label
    }
}

/// Carpeta con la que se resume un elemento: el perfil de Cargo o la salida de
/// Gradle que lo contiene.
fn group(label: &str) -> String {
    let parts: Vec<&str> = label.split('/').collect();
    let profile = parts
        .iter()
        .take(3)
        .position(|p| matches!(*p, "debug" | "release"));
    match (parts.as_slice(), profile) {
        (["target", ..], Some(end)) => parts[..=end].join("/"),
        (["android", "app", "build", ..], _) => "android/app/build".to_string(),
        (["android", "build", ..], _) => "android/build".to_string(),
        _ => label.to_string(),
    }
}

/// Muestra el alcance: qué se borra, qué se conserva y cuánto se recupera.
///
/// Resume por carpeta; con `detailed` lista cada elemento.
pub fn render(plan: &Plan, detailed: bool) -> String {
    let mut out = format!("Proyecto: {}\n", plan.root.display());
    if plan.items.is_empty() {
        out.push_str("\nNo hay compilaciones para borrar.\n");
    } else {
        out.push_str("\nSe puede borrar (se vuelve a generar al compilar):\n");
        let mut rows: Vec<(String, u64)> = Vec::new();
        for item in &plan.items {
            let label = if detailed {
                item.label.clone()
            } else {
                group(&item.label)
            };
            match rows.last_mut() {
                Some((last, bytes)) if *last == label => *bytes += item.bytes,
                _ => rows.push((label, item.bytes)),
            }
        }
        for (label, bytes) in rows {
            out.push_str(&format!("  {:>10}  {label}\n", output::size(bytes)));
        }
    }
    if !plan.skipped.is_empty() {
        out.push_str("\nSe conserva:\n");
        for skipped in &plan.skipped {
            out.push_str(&format!("  {} — {}\n", skipped.label, skipped.reason));
        }
    }
    out.push_str(&format!(
        "\nEspacio recuperable: {}\n",
        output::size(plan.recoverable)
    ));
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// Proyecto temporal con compilaciones, que se borra al terminar.
    struct Sandbox {
        base: PathBuf,
        facts: Facts,
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().expect("carpeta")).expect("crear carpeta");
        fs::write(path, vec![7u8; bytes]).expect("escribir");
    }

    const BUILT: &[&str] = &[
        "target/debug/deps/libtienda.rlib",
        "target/debug/build/x/out/gen.rs",
        "target/debug/.fingerprint/x/dep",
        "target/debug/incremental/a/b.o",
        "target/debug/tienda",
        "target/debug/tienda.d",
        "target/debug/libtienda.dylib",
        "target/debug/tienda.app/Contents/MacOS/tienda",
        "target/release/deps/tienda-1",
        "target/release/.fingerprint/x/dep",
        "target/aarch64-linux-android/debug/.fingerprint/x/dep",
        "target/aarch64-linux-android/debug/deps/libtienda.so",
        "target/nui/icons/icon.icns",
        "android/app/build/intermediates/dex/a.dex",
        "android/app/build/outputs/apk/debug/app-debug.apk",
        "android/build/reports/r.html",
        "android/.gradle/buildOutputCleanup/c",
        "android/.gradle/8.9/fileHashes/f",
        "android/app/src/main/jniLibs/arm64-v8a/libtienda.so",
    ];

    const KEPT: &[&str] = &[
        "Cargo.toml",
        "Cargo.lock",
        "src/ui.rs",
        "assets/logo.png",
        "datos.sqlite",
        "clave.jks",
        "android/local.properties",
        "android/app/build.gradle.kts",
        "android/gradle/wrapper/gradle-wrapper.jar",
        "android/app/src/main/AndroidManifest.xml",
        "android/app/src/main/jniLibs/arm64-v8a/libajena.so",
        "android/app/build/outputs/apk/release/app-release.apk",
        "android/app/build/outputs/bundle/release/app-release.aab",
        "target/release/tienda",
        "target/release/tienda.app/Contents/MacOS/tienda",
        "target/nui/hot-state/estado.bin",
        "target/notas/mias.txt",
        "target/debug/otra-herramienta",
    ];

    fn sandbox(label: &str) -> Sandbox {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "uidectl-clean {label} ñ-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("tienda")).expect("crear proyecto");
        let base = crate::paths::canonicalize(&base).expect("ruta canónica");
        let root = base.join("tienda");
        for path in BUILT.iter().chain(KEPT) {
            write(&root.join(path), 5000);
        }
        write(&root.join("target/CACHEDIR.TAG"), 10);
        Sandbox {
            facts: Facts {
                target: root.join("target"),
                root,
                shared: false,
                package: "tienda".into(),
                bins: vec!["tienda".into()],
                lib: Some("tienda".into()),
                processes: Vec::new(),
            },
            base,
        }
    }

    /// Lista de archivos con su contenido.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, u64)> {
        let mut out = Vec::new();
        for entry in entries(dir) {
            let meta = fs::symlink_metadata(&entry).expect("metadatos");
            if meta.is_dir() {
                out.extend(snapshot(&entry));
            } else {
                out.push((entry, meta.len()));
            }
        }
        out
    }

    fn reason<'a>(plan: &'a Plan, label: &str) -> &'a str {
        plan.skipped
            .iter()
            .find(|skipped| skipped.label == label)
            .map(|skipped| skipped.reason.as_str())
            .unwrap_or_else(|| panic!("{label} no figura entre lo conservado: {:?}", plan.skipped))
    }

    #[test]
    fn borra_lo_generado_y_conserva_todo_lo_demas() {
        let sandbox = sandbox("completo");
        let root = &sandbox.facts.root;
        let outcome = plan(&sandbox.facts).expect("plan").remove();
        assert_eq!(outcome.errors, Vec::<String>::new());
        assert_eq!(outcome.kept, Vec::<PathBuf>::new());
        for path in BUILT {
            assert!(!root.join(path).exists(), "tenía que borrarse: {path}");
        }
        for path in KEPT {
            assert!(root.join(path).is_file(), "tenía que conservarse: {path}");
        }
        assert_eq!(outcome.files, BUILT.len());
    }

    #[test]
    fn calcular_y_mostrar_no_borra_nada() {
        let sandbox = sandbox("dry-run");
        let before = snapshot(&sandbox.base);
        let plan = plan(&sandbox.facts).expect("plan");
        let (text, detail) = (render(&plan, false), render(&plan, true));
        drop(plan);
        assert_eq!(snapshot(&sandbox.base), before);
        assert!(detail.contains("target/debug/deps"), "{detail}");
        assert!(!text.contains("target/debug/deps"), "{text}");
        for folder in [
            "target/debug\n",
            "target/release\n",
            "target/aarch64-linux-android/debug\n",
            "target/nui/icons\n",
            "android/app/build\n",
            "android/.gradle\n",
        ] {
            assert_eq!(text.matches(folder).count(), 1, "{folder:?}: {text}");
        }
        assert!(text.contains("Espacio recuperable:"), "{text}");
        assert!(text.contains("archivo release terminado"), "{text}");
    }

    #[test]
    fn lo_liberado_coincide_con_lo_anunciado() {
        let sandbox = sandbox("espacio");
        let plan = plan(&sandbox.facts).expect("plan");
        let announced = plan.recoverable;
        assert!(announced >= 5000 * BUILT.len() as u64);
        assert_eq!(plan.remove().freed, announced);
    }

    #[test]
    fn un_enlace_fisico_conservado_no_cuenta_como_espacio_libre() {
        let sandbox = sandbox("hardlink");
        let root = &sandbox.facts.root;
        let before = plan(&sandbox.facts).expect("plan").recoverable;
        // Cargo enlaza `deps/tienda-1` con el ejecutable release, que se conserva.
        fs::remove_file(root.join("target/release/tienda")).expect("quitar");
        fs::hard_link(
            root.join("target/release/deps/tienda-1"),
            root.join("target/release/tienda"),
        )
        .expect("enlazar");
        let plan = plan(&sandbox.facts).expect("plan");
        assert!(plan.recoverable < before);
        let announced = plan.recoverable;
        assert_eq!(plan.remove().freed, announced);
        assert!(root.join("target/release/tienda").is_file());
    }

    #[test]
    fn repetir_la_limpieza_no_encuentra_nada() {
        let sandbox = sandbox("dos-veces");
        plan(&sandbox.facts).expect("plan").remove();
        let second = plan(&sandbox.facts).expect("plan");
        assert_eq!(second.recoverable, 0);
        assert_eq!(second.remove().files, 0);
    }

    #[test]
    fn no_sigue_enlaces_simbolicos_de_adentro() {
        let sandbox = sandbox("enlace-interno");
        let outside = sandbox.base.join("vecino");
        write(&outside.join("importante.txt"), 100);
        let deps = sandbox.facts.root.join("target/debug/deps");
        symlink(&outside, deps.join("carpeta")).expect("enlace");
        symlink(outside.join("importante.txt"), deps.join("archivo")).expect("enlace");
        let outcome = plan(&sandbox.facts).expect("plan").remove();
        assert!(outside.join("importante.txt").is_file());
        assert_eq!(outcome.kept, [deps.join("archivo"), deps.join("carpeta")]);
    }

    #[test]
    fn un_target_que_es_enlace_se_omite() {
        let sandbox = sandbox("target-enlace");
        let target = &sandbox.facts.target;
        let moved = sandbox.base.join("compartida");
        fs::rename(target, &moved).expect("mover");
        symlink(&moved, target).expect("enlace");
        let before = snapshot(&moved);
        let plan = plan(&sandbox.facts).expect("plan");
        assert!(reason(&plan, "target").contains("enlace simbólico"));
        plan.remove();
        assert_eq!(snapshot(&moved), before);
    }

    #[test]
    fn carpetas_intermedias_que_son_enlaces_se_omiten() {
        let sandbox = sandbox("deps-enlace");
        let root = &sandbox.facts.root;
        for path in ["target/debug", "android/app/build", "android/.gradle"] {
            let moved = sandbox.base.join(path.replace('/', "_"));
            fs::rename(root.join(path), &moved).expect("mover");
            symlink(&moved, root.join(path)).expect("enlace");
        }
        let plan = plan(&sandbox.facts).expect("plan");
        for path in ["target/debug", "android/app/build", "android/.gradle"] {
            assert!(reason(&plan, path).contains("enlace simbólico"));
        }
        plan.remove();
        assert!(
            sandbox
                .base
                .join("target_debug/deps/libtienda.rlib")
                .is_file()
        );
        assert!(
            sandbox
                .base
                .join("android_.gradle/buildOutputCleanup/c")
                .is_file()
        );
    }

    #[test]
    fn un_enlace_puesto_despues_de_calcular_no_escapa() {
        let sandbox = sandbox("carrera");
        let root = &sandbox.facts.root;
        let outside = sandbox.base.join("vecino");
        write(&outside.join("importante.txt"), 100);
        let plan = plan(&sandbox.facts).expect("plan");
        let app_build = root.join("android/app/build");
        fs::rename(&app_build, sandbox.base.join("aparte")).expect("mover");
        fs::create_dir_all(outside.join("intermediates")).expect("crear");
        write(&outside.join("intermediates/ajeno.txt"), 100);
        symlink(&outside, &app_build).expect("enlace");
        plan.remove();
        assert!(outside.join("importante.txt").is_file());
        assert!(outside.join("intermediates/ajeno.txt").is_file());
    }

    #[test]
    fn una_compilacion_externa_o_compartida_se_omite() {
        let mut sandbox = sandbox("externa");
        sandbox.facts.shared = true;
        let shared = plan(&sandbox.facts).expect("plan");
        assert!(reason(&shared, "target").contains("varios paquetes"));
        assert!(
            shared
                .items
                .iter()
                .all(|item| !item.label.starts_with("target"))
        );

        sandbox.facts.shared = false;
        let external = sandbox.base.join("otra-target");
        write(&external.join("CACHEDIR.TAG"), 1);
        write(&external.join("debug/deps/x"), 1);
        sandbox.facts.target = external.clone();
        let plan = plan(&sandbox.facts).expect("plan");
        assert!(reason(&plan, &external.display().to_string()).contains("fuera del proyecto"));
        plan.remove();
        assert!(external.join("debug/deps/x").is_file());
    }

    #[test]
    fn un_target_igual_a_la_raiz_o_sin_marca_se_omite() {
        let mut sandbox = sandbox("raiz");
        fs::remove_file(sandbox.facts.target.join("CACHEDIR.TAG")).expect("quitar marca");
        let unmarked = plan(&sandbox.facts).expect("plan");
        assert!(reason(&unmarked, "target").contains("Cargo"));
        sandbox.facts.target = sandbox.facts.root.clone();
        let root = plan(&sandbox.facts).expect("plan");
        assert!(
            root.items
                .iter()
                .all(|item| item.label.starts_with("android/"))
        );
    }

    #[test]
    fn el_bloqueo_de_cargo_protege_solo_ese_perfil() {
        let sandbox = sandbox("bloqueo");
        let lock = sandbox.facts.target.join("debug/.cargo-lock");
        write(&lock, 0);
        let held = File::options().write(true).open(&lock).expect("abrir");
        held.lock().expect("bloquear");
        let plan = plan(&sandbox.facts).expect("plan");
        assert!(reason(&plan, "target/debug").contains("otra compilación"));
        assert!(
            plan.items
                .iter()
                .any(|item| item.label == "target/release/deps")
        );
        plan.remove();
        assert!(
            sandbox
                .facts
                .target
                .join("debug/deps/libtienda.rlib")
                .is_file()
        );
        assert!(!sandbox.facts.target.join("release/deps").exists());
    }

    #[test]
    fn cargo_no_puede_entrar_mientras_se_limpia() {
        let sandbox = sandbox("retiene");
        let lock = sandbox.facts.target.join("debug/.cargo-lock");
        write(&lock, 0);
        let plan = plan(&sandbox.facts).expect("plan");
        let other = File::options().write(true).open(&lock).expect("abrir");
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        plan.remove();
        assert!(other.try_lock().is_ok());
        assert!(lock.is_file(), "el archivo de bloqueo se conserva");
    }

    #[test]
    fn una_app_abierta_protege_su_carpeta() {
        let mut sandbox = sandbox("abierta");
        let root = sandbox.facts.root.display().to_string();
        sandbox.facts.processes = vec![format!("{root}/target/debug/tienda --algo")];
        let running = plan(&sandbox.facts).expect("plan");
        assert!(reason(&running, "target/debug").contains("en marcha"));
        assert!(
            running
                .items
                .iter()
                .any(|item| item.label == "target/release/deps")
        );
    }

    #[test]
    fn una_compilacion_en_marcha_protege_todo() {
        let mut sandbox = sandbox("en-marcha");
        let root = sandbox.facts.root.display().to_string();
        for command in [
            format!("/x/bin/cargo build --manifest-path {root}/Cargo.toml"),
            format!("java -Dorg.gradle.appname=gradlew -p {root}/android/ {root}/target/debug/x"),
        ] {
            sandbox.facts.processes = vec![command.clone()];
            let plan = plan(&sandbox.facts).expect("plan");
            assert!(
                reason(&plan, "target/debug").contains("en marcha"),
                "{command}"
            );
        }
    }

    #[test]
    fn procesos_de_windows_en_uso() {
        let uses =
            |line: &str| windows_process_uses(line, r"D:\mi app\target\debug/", r"D:\mi app");
        for line in [
            "D:\\mi app\\target\\debug\\tienda.exe\t\"D:\\mi app\\target\\debug\\tienda.exe\"",
            "d:\\MI APP\\target\\debug\\tienda.exe\t",
            "C:\\r\\cargo.exe\tcargo build --manifest-path \"D:\\mi app\\Cargo.toml\"",
            "C:\\r\\rustc.exe\t\"C:\\r\\rustc.exe\" --out-dir \"\\\\?\\D:\\mi app\\target\\debug\\deps\"",
            "C:\\r\\nui.exe\t\"C:\\r\\nui.exe\" dev --project \"D:\\mi app\"",
        ] {
            assert!(uses(line), "{line}");
        }
        for line in [
            "C:\\r\\nui.exe\t\"C:\\r\\nui.exe\" clean --project \"D:\\mi app\"",
            "C:\\e\\code.exe\tcode \"D:\\mi app\\src\\ui.rs\"",
            "C:\\r\\cargo.exe\tcargo build --manifest-path \"D:\\mi app-otra\\Cargo.toml\"",
            "Registry\t",
        ] {
            assert!(!uses(line), "{line}");
        }
    }

    #[test]
    fn la_lista_de_procesos_incluye_a_este() {
        let own = std::env::current_exe().expect("exe");
        let name = own.file_stem().expect("nombre").to_string_lossy();
        let processes = running_processes().expect("procesos");
        assert!(processes.iter().any(|line| line.contains(&*name)));
    }

    #[test]
    fn nombrar_el_proyecto_no_es_usarlo() {
        let mut sandbox = sandbox("sin-uso");
        let root = sandbox.facts.root.display().to_string();
        sandbox.facts.processes = vec![
            format!("nui clean {root}"),
            format!("vim {root}/src/ui.rs"),
            format!("cargo build --manifest-path {root}-otra/Cargo.toml"),
        ];
        let plan = plan(&sandbox.facts).expect("plan");
        assert!(
            plan.items
                .iter()
                .any(|item| item.label == "target/debug/deps")
        );
    }

    #[test]
    fn claves_y_bases_sobreviven_dentro_de_lo_generado() {
        let sandbox = sandbox("claves");
        let deps = sandbox.facts.target.join("debug/deps");
        let secrets = ["a.jks", "b.KEYSTORE", "c.p12", "d.pem", "e.sqlite3", ".env"];
        for name in secrets {
            write(&deps.join(name), 10);
        }
        let outcome = plan(&sandbox.facts).expect("plan").remove();
        assert_eq!(outcome.kept.len(), secrets.len());
        for name in secrets {
            assert!(deps.join(name).is_file(), "{name}");
        }
        assert!(!deps.join("libtienda.rlib").exists());
    }

    #[test]
    fn el_motor_y_las_carpetas_generales_se_rechazan() {
        let mut sandbox = sandbox("motor");
        for name in ["engine", "ui"] {
            sandbox.facts.package = name.into();
            assert!(plan(&sandbox.facts).expect_err(name).contains("motor NUI"));
        }
        sandbox.facts.package = "tienda".into();
        write(&sandbox.facts.root.join("engine/Cargo.toml"), 1);
        assert!(
            plan(&sandbox.facts)
                .expect_err("motor")
                .contains("motor NUI")
        );

        sandbox.facts.root = PathBuf::from("/");
        assert!(plan(&sandbox.facts).is_err());
        sandbox.facts.root = crate::env::home().expect("HOME");
        assert!(plan(&sandbox.facts).is_err());
    }

    #[test]
    fn un_proyecto_sin_compilar_no_tiene_nada_para_borrar() {
        let sandbox = sandbox("vacio");
        fs::remove_dir_all(&sandbox.facts.target).expect("quitar target");
        fs::remove_dir_all(sandbox.facts.root.join("android")).expect("quitar android");
        let plan = plan(&sandbox.facts).expect("plan");
        assert!(plan.items.is_empty() && plan.skipped.is_empty());
        assert!(render(&plan, false).contains("No hay compilaciones para borrar."));
    }

    #[test]
    fn un_error_de_permisos_se_informa_y_sigue_con_el_resto() {
        use std::os::unix::fs::PermissionsExt;
        let sandbox = sandbox("permisos");
        let locked = sandbox.facts.target.join("debug/build/x/out");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("bloquear");
        let outcome = plan(&sandbox.facts).expect("plan").remove();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("desbloquear");
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        assert!(locked.join("gen.rs").is_file());
        assert!(!sandbox.facts.target.join("debug/deps").exists());
    }
}

#[cfg(all(test, windows))]
#[test]
fn windows_enlaces_duros_cuentan_una_vez() {
    let dir = std::env::temp_dir().join(format!("nui-usage-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let a = dir.join("original");
    let b = dir.join("enlace");
    fs::write(&a, b"nui").unwrap();
    fs::hard_link(&a, &b).unwrap();
    let mut usage = Usage::default();
    usage.add(&a);
    assert_eq!(usage.allocated, 3);
    assert_eq!(usage.recoverable(), 0);
    usage.add(&b);
    assert_eq!(usage.allocated, 3);
    assert_eq!(usage.recoverable(), 3);
    fs::remove_dir_all(dir).unwrap();
}
