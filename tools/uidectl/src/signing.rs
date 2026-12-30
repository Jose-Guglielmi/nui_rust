//! Firma release de APKs para la CLI `uidectl`.
//!
//! `nui build --release` (y por tanto `install -android`/`dev -android` release)
//! necesita un keystore estable: si la firma cambia entre builds, Android
//! rechaza actualizar una app ya instalada. Este módulo garantiza un keystore
//! propio en `~/.nui/`:
//!
//! - `~/.nui/` se crea con permisos `0700`;
//! - `~/.nui/release.jks` se genera con `keytool` (RSA 4096, alias
//!   `nui-release`) la primera vez, con permisos `0600`;
//! - `~/.nui/release.properties` guarda `storeFile`, `storePassword`,
//!   `keyAlias` y `keyPassword` con permisos `0600`.
//!
//! En Windows se aplica una DACL de propietario a los archivos de firma.
//! La contraseña usa 32 bytes aleatorios del sistema, en hexadecimal. Nunca se
//! imprime ni se incluye en los mensajes de error (sí viaja como argumento de
//! `keytool`, que es la única forma de pasarla sin interacción).
//!
//! Solo se usa `std`, sin dependencias externas. La construcción del comando
//! de `keytool` está separada de su ejecución para poder testear con un HOME
//! temporal y sin invocar `keytool` real.

use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Rutas del keystore release y de su archivo de propiedades.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningPaths {
    /// `~/.nui/release.jks`.
    pub keystore: PathBuf,
    /// `~/.nui/release.properties`.
    pub properties: PathBuf,
}

/// Nombre del alias del keystore release.
const KEY_ALIAS: &str = "nui-release";
const SIGNING_SECTION: &str = "package.metadata.nui.signing";

static TEMP_PROPERTIES_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Configuración no secreta de firma en `[package.metadata.nui.signing]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProjectSigningMetadata {
    keystore: Option<PathBuf>,
    key_alias: Option<String>,
}

/// Variables de entorno admitidas para firma Android. Los valores sensibles
/// solo se leen del entorno; nunca de `Cargo.toml`.
#[derive(Clone, Default, PartialEq, Eq)]
struct SigningEnvironment {
    keystore: Option<PathBuf>,
    store_password: Option<String>,
    key_alias: Option<String>,
    key_password: Option<String>,
}

impl std::fmt::Debug for SigningEnvironment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SigningEnvironment")
            .field("keystore", &self.keystore)
            .field(
                "store_password",
                &self.store_password.as_ref().map(|_| "[REDACTED]"),
            )
            .field("key_alias", &self.key_alias)
            .field(
                "key_password",
                &self.key_password.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl SigningEnvironment {
    fn from_process() -> Result<Self, String> {
        Ok(Self {
            keystore: read_signing_env("NUI_KEYSTORE")?.map(PathBuf::from),
            store_password: read_signing_env("NUI_KEYSTORE_PASSWORD")?,
            key_alias: read_signing_env("NUI_KEY_ALIAS")?,
            key_password: read_signing_env("NUI_KEY_PASSWORD")?,
        })
    }

    fn has_any_value(&self) -> bool {
        self.keystore.is_some()
            || self.store_password.is_some()
            || self.key_alias.is_some()
            || self.key_password.is_some()
    }
}

/// Configuración custom ya resuelta; contiene secretos y no se imprime.
#[derive(Clone, PartialEq, Eq)]
struct CustomSigningConfig {
    keystore: PathBuf,
    store_password: String,
    key_alias: String,
    key_password: String,
}

impl std::fmt::Debug for CustomSigningConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CustomSigningConfig")
            .field("keystore", &self.keystore)
            .field("store_password", &"[REDACTED]")
            .field("key_alias", &self.key_alias)
            .field("key_password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SigningSelection {
    DefaultKeystore,
    Custom(CustomSigningConfig),
}

/// Archivo de propiedades que se pasa a Gradle. El keystore propio usa un
/// archivo temporal 0600 y se elimina al terminar el build; el keystore
/// autogenerado conserva su archivo persistente en `~/.nui`.
pub(crate) struct SigningPropertiesFile {
    path: PathBuf,
    remove_on_drop: bool,
}

impl SigningPropertiesFile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SigningPropertiesFile {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Mensaje cuando el JDK no expone `keytool`.
const KEYTOOL_MISSING: &str = "keytool no encontrado; corré `nui setup`";

/// Asegura el keystore release en `~/.nui/` y devuelve sus rutas.
///
/// Es idempotente: si `release.jks` y `release.properties` ya existen, solo
/// devuelve las rutas sin tocar nada. Si falta el keystore, lo genera con
/// `keytool` del JDK detectado (`$JAVA_HOME/bin/keytool` o el `PATH`) y escribe
/// las propiedades. Nunca imprime la contraseña.
pub fn ensure_release_keystore() -> Result<SigningPaths, String> {
    let home = crate::env::home()
        .ok_or_else(|| "no se pudo determinar el HOME del usuario".to_string())?;
    let base = home.join(".nui");
    let java_home = crate::env::find_java_home();
    let path_env = std::env::var_os("PATH");
    ensure_release_keystore_at(
        &base,
        java_home.as_deref(),
        path_env.as_deref(),
        run_keytool,
    )
}

/// ¿Compilar este proyecto en release crearía la clave local de `~/.nui`?
///
/// Solo si no hay una clave propia configurada y la local todavía no existe.
pub(crate) fn would_create_default_key(manifest: &Path) -> Result<bool, String> {
    let text = fs::read_to_string(manifest)
        .map_err(|e| format!("no se pudo leer '{}': {e}", manifest.display()))?;
    let metadata = parse_project_signing_metadata(&text)?;
    let custom = metadata.keystore.is_some()
        || metadata.key_alias.is_some()
        || SigningEnvironment::from_process()?.has_any_value();
    let exists = crate::env::home().is_some_and(|home| {
        home.join(".nui/release.jks").is_file() && home.join(".nui/release.properties").is_file()
    });
    Ok(!custom && !exists)
}

/// ¿El APK o AAB tiene una firma? Lee el directorio central del ZIP.
///
/// Acepta la firma v2/v3 del APK (bloque «APK Sig Block 42» antes del
/// directorio central) y la de tipo JAR (`META-INF/*.RSA|DSA|EC`), que es la
/// que usan los AAB. No valida el certificado.
pub(crate) fn package_is_signed(path: &Path) -> Result<bool, String> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    const INVALID: &str = "no es un paquete ZIP válido";
    const MAGIC: &[u8; 16] = b"APK Sig Block 42";
    let read_at = |file: &mut fs::File, offset: u64, length: usize| -> Result<Vec<u8>, String> {
        let mut bytes = vec![0; length];
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(|e| format!("{INVALID}: {e}"))?;
        Ok(bytes)
    };
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    // Fin del directorio central: 22 bytes más un comentario de hasta 64 KiB.
    let tail_length = size.min(22 + 65_535);
    let tail = read_at(&mut file, size - tail_length, tail_length as usize)?;
    let end = tail
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .filter(|end| end + 22 <= tail.len())
        .ok_or(INVALID)?;
    let word = |at: usize| u32::from_le_bytes([tail[at], tail[at + 1], tail[at + 2], tail[at + 3]]);
    let (length, offset) = (u64::from(word(end + 12)), u64::from(word(end + 16)));
    if offset + length > size {
        return Err(INVALID.to_string());
    }
    if offset >= 16 && read_at(&mut file, offset - 16, 16)? == MAGIC {
        return Ok(true);
    }
    let directory = read_at(&mut file, offset, length as usize)?;
    let mut at = 0;
    while let Some(header) = directory.get(at..at + 46) {
        if !header.starts_with(b"PK\x01\x02") {
            break;
        }
        let half = |at: usize| usize::from(u16::from_le_bytes([header[at], header[at + 1]]));
        let (name, extra, comment) = (half(28), half(30), half(32));
        let bytes = directory.get(at + 46..at + 46 + name).ok_or(INVALID)?;
        let entry = String::from_utf8_lossy(bytes).to_uppercase();
        if entry.starts_with("META-INF/")
            && [".RSA", ".DSA", ".EC"]
                .iter()
                .any(|end| entry.ends_with(end))
        {
            return Ok(true);
        }
        at += 46 + name + extra + comment;
    }
    Ok(false)
}

/// Resuelve y prepara la firma para un proyecto. Sin configuración custom
/// conserva el keystore estable de `~/.nui`; con keystore propio, las
/// contraseñas solo se leen del entorno y se materializan temporalmente para
/// Gradle, fuera del repositorio.
pub(crate) fn release_properties_for_project(
    manifest: &Path,
) -> Result<SigningPropertiesFile, String> {
    let manifest_text = fs::read_to_string(manifest).map_err(|e| {
        format!(
            "no se pudo leer el Cargo.toml de firma '{}': {e}",
            manifest.display()
        )
    })?;
    let metadata = parse_project_signing_metadata(&manifest_text)?;
    let environment = SigningEnvironment::from_process()?;
    let project_dir = manifest.parent().unwrap_or_else(|| Path::new("."));
    match resolve_signing_selection(project_dir, metadata, environment)? {
        SigningSelection::DefaultKeystore => {
            let paths = ensure_release_keystore()?;
            Ok(SigningPropertiesFile {
                path: paths.properties,
                remove_on_drop: false,
            })
        }
        SigningSelection::Custom(config) => {
            if !config.keystore.is_file() {
                return Err(format!(
                    "el keystore Android configurado no existe o no es un archivo: {}",
                    config.keystore.display()
                ));
            }
            write_temporary_properties(&config)
        }
    }
}

fn read_signing_env(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(value) if value.trim().is_empty() => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(format!("{name} debe contener texto UTF-8 válido."))
        }
    }
}

/// Resuelve la precedencia por campo: entorno > metadata > default. Las
/// contraseñas son exclusivamente de entorno para evitar secretos en Cargo.toml.
fn resolve_signing_selection(
    project_dir: &Path,
    metadata: ProjectSigningMetadata,
    environment: SigningEnvironment,
) -> Result<SigningSelection, String> {
    let metadata_is_configured = metadata.keystore.is_some() || metadata.key_alias.is_some();
    let environment_is_configured = environment.has_any_value();
    let ProjectSigningMetadata {
        keystore: metadata_keystore,
        key_alias: metadata_key_alias,
    } = metadata;
    let SigningEnvironment {
        keystore: env_keystore,
        store_password,
        key_alias: env_key_alias,
        key_password,
    } = environment;
    let keystore = env_keystore
        .or(metadata_keystore)
        .map(|path| resolve_configured_path(project_dir, path));
    let key_alias = env_key_alias
        .or(metadata_key_alias)
        .unwrap_or_else(|| KEY_ALIAS.to_string());

    if keystore.is_none() && !environment_is_configured && !metadata_is_configured {
        return Ok(SigningSelection::DefaultKeystore);
    }

    let keystore = keystore.ok_or_else(|| {
        "la configuración custom de firma requiere `NUI_KEYSTORE` o \
         `keystore = \"...\"` en [package.metadata.nui.signing]."
            .to_string()
    })?;
    let store_password = store_password.ok_or_else(|| {
        "falta NUI_KEYSTORE_PASSWORD para el keystore custom; no guardes la \
         contraseña en Cargo.toml."
            .to_string()
    })?;
    let key_password = key_password.ok_or_else(|| {
        "falta NUI_KEY_PASSWORD para el keystore custom; no guardes la \
         contraseña en Cargo.toml."
            .to_string()
    })?;
    if key_alias.trim().is_empty() {
        return Err("NUI_KEY_ALIAS / key_alias no puede estar vacío.".to_string());
    }

    Ok(SigningSelection::Custom(CustomSigningConfig {
        keystore,
        store_password,
        key_alias,
        key_password,
    }))
}

fn resolve_configured_path(project_dir: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        project_dir.join(path)
    }
}

fn parse_project_signing_metadata(text: &str) -> Result<ProjectSigningMetadata, String> {
    let mut in_section = false;
    let mut has_section = false;
    let mut metadata = ProjectSigningMetadata::default();

    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            let header = line.trim_start_matches('[').trim_end_matches(']').trim();
            in_section = header == SIGNING_SECTION;
            has_section |= in_section;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "keystore" | "key_alias" => {
                let parsed = parse_toml_string(value).ok_or_else(|| {
                    format!("{key} de [{SIGNING_SECTION}] debe ser un string entre comillas.")
                })?;
                if parsed.trim().is_empty() {
                    return Err(format!(
                        "{key} de [{SIGNING_SECTION}] no puede estar vacío."
                    ));
                }
                if key == "keystore" {
                    metadata.keystore = Some(PathBuf::from(parsed));
                } else {
                    metadata.key_alias = Some(parsed);
                }
            }
            "store_password" | "key_password" => {
                return Err(format!(
                    "[{SIGNING_SECTION}] no admite contraseñas en Cargo.toml. \
                     Usá NUI_KEYSTORE_PASSWORD y NUI_KEY_PASSWORD."
                ));
            }
            _ => {}
        }
    }

    if !has_section {
        return Ok(ProjectSigningMetadata::default());
    }
    Ok(metadata)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut quote = '\0';
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' && quote == '"' {
                escaped = true;
            } else if ch == quote {
                in_string = false;
            }
        } else if ch == '"' || ch == '\'' {
            in_string = true;
            quote = ch;
        } else if ch == '#' {
            return &line[..index];
        }
    }
    line
}

fn parse_toml_string(value: &str) -> Option<String> {
    let (quote, rest) = match value.as_bytes().first() {
        Some(b'"') => ('"', &value[1..]),
        Some(b'\'') => ('\'', &value[1..]),
        _ => return None,
    };
    let mut output = String::new();
    let mut chars = rest.chars();
    loop {
        let ch = chars.next()?;
        if ch == quote {
            return chars.as_str().trim().is_empty().then_some(output);
        }
        if quote == '"' && ch == '\\' {
            match chars.next()? {
                '"' => output.push('"'),
                '\\' => output.push('\\'),
                'n' => output.push('\n'),
                'r' => output.push('\r'),
                't' => output.push('\t'),
                other => output.push(other),
            }
        } else {
            output.push(ch);
        }
    }
}

fn write_temporary_properties(
    config: &CustomSigningConfig,
) -> Result<SigningPropertiesFile, String> {
    let temp_dir = std::env::temp_dir();
    for _ in 0..128 {
        let counter = TEMP_PROPERTIES_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = temp_dir.join(format!(
            "nui-signing-{}-{counter}.properties",
            std::process::id()
        ));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "no se pudo crear el archivo temporal de firma '{}': {error}",
                    path.display()
                ));
            }
        };

        #[cfg(windows)]
        if let Err(error) = crate::win::private(&path) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        let store_file = config.keystore.to_string_lossy().replace('\\', "/");
        let contents = format!(
            "storeFile={}\nstorePassword={}\nkeyAlias={}\nkeyPassword={}\n",
            escape_java_property(&store_file),
            escape_java_property(&config.store_password),
            escape_java_property(&config.key_alias),
            escape_java_property(&config.key_password),
        );
        if let Err(error) = file.write_all(contents.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(format!(
                "no se pudo escribir el archivo temporal de firma '{}': {error}",
                path.display()
            ));
        }
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
                let _ = fs::remove_file(&path);
                return Err(format!(
                    "no se pudieron asignar permisos 0600 al archivo temporal de firma '{}': \
                     {error}",
                    path.display()
                ));
            }
        }
        return Ok(SigningPropertiesFile {
            path,
            remove_on_drop: true,
        });
    }
    Err("no se pudo reservar un nombre único para el archivo temporal de firma.".to_string())
}

/// Escapa una propiedad Java escrita como UTF-8 y leída por Gradle mediante
/// `Properties.load(InputStream)` (ISO-8859-1).
fn escape_java_property(value: &str) -> String {
    let mut escaped = String::new();
    for (index, ch) in value.chars().enumerate() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\t' => escaped.push_str("\\t"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\u{000c}' => escaped.push_str("\\f"),
            '=' | ':' | '#' | '!' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            ' ' if index == 0 => escaped.push_str("\\ "),
            ch if !(('\u{0020}'..='\u{007e}').contains(&ch)) => {
                let mut encoded = [0; 2];
                for unit in ch.encode_utf16(&mut encoded).iter() {
                    escaped.push_str(&format!("\\u{unit:04X}"));
                }
            }
            ch => escaped.push(ch),
        }
    }
    escaped
}

/// Implementación inyectable de [`ensure_release_keystore`].
///
/// `base` permite usar un directorio temporal en tests (nunca el HOME real) y
/// `generate` separa la construcción del comando de su ejecución: los tests
/// pasan un generador falso y así no invocan `keytool`.
fn ensure_release_keystore_at<F>(
    base: &Path,
    java_home: Option<&Path>,
    path_env: Option<&OsStr>,
    generate: F,
) -> Result<SigningPaths, String>
where
    F: FnOnce(&Path, &[String]) -> Result<(), String>,
{
    let paths = SigningPaths {
        keystore: base.join("release.jks"),
        properties: base.join("release.properties"),
    };

    if paths.keystore.is_file() {
        if paths.properties.is_file() {
            return Ok(paths);
        }
        return Err(format!(
            "existe {} pero falta {}; no se puede recuperar la contraseña del \
             keystore. Restaurá el archivo de propiedades desde tu respaldo o \
             mové ambos archivos fuera de ~/.nui para generar una firma nueva.",
            paths.keystore.display(),
            paths.properties.display()
        ));
    }

    ensure_private_dir(base)?;

    // Si quedaron propiedades de una corrida anterior, se reutiliza la
    // contraseña para que el keystore regenerado siga siendo válido para los
    // APKs ya publicados con esa firma.
    let password = if paths.properties.is_file() {
        let text = fs::read_to_string(&paths.properties)
            .map_err(|e| format!("no se pudo leer {}: {e}", paths.properties.display()))?;
        read_store_password(&text)?
    } else {
        random_password()?
    };

    let keytool = find_keytool(java_home, path_env).ok_or_else(|| KEYTOOL_MISSING.to_string())?;
    let args = keytool_genkeypair_args(&paths.keystore, &password);
    generate(&keytool, &args)?;
    restrict_keystore_permissions(&paths.keystore)?;

    write_properties(&paths.properties, &paths.keystore, &password)?;

    println!(
        "AVISO: Se creó ~/.nui/release.jks. Respaldá ese archivo y \
         ~/.nui/release.properties: sin ellos no podrás actualizar apps ya \
         instaladas/publicadas con esta firma."
    );
    Ok(paths)
}

/// Crea `base` (si falta) y fuerza permisos `0700` en Unix.
fn ensure_private_dir(base: &Path) -> Result<(), String> {
    if !base.is_dir() {
        fs::create_dir_all(base)
            .map_err(|e| format!("no se pudo crear el directorio {}: {e}", base.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(base, fs::Permissions::from_mode(0o700)).map_err(|e| {
            format!(
                "no se pudieron asignar permisos 0700 a {}: {e}",
                base.display()
            )
        })?;
    }
    Ok(())
}

/// Fuerza permisos `0600` en el keystore recién generado (Unix).
///
/// `keytool` crea `release.jks` con el umask del proceso (típicamente `0644`),
/// lo que deja el material de firma legible por otros usuarios.
fn restrict_keystore_permissions(keystore: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(keystore, fs::Permissions::from_mode(0o600)).map_err(|e| {
            format!(
                "no se pudieron asignar permisos 0600 a {}: {e}",
                keystore.display()
            )
        })?;
    }
    #[cfg(windows)]
    crate::win::private(keystore)?;
    #[cfg(not(any(unix, windows)))]
    {
        let _ = keystore;
    }
    Ok(())
}

/// Construye los argumentos de `keytool -genkeypair` (sin ejecutarlo).
///
/// Se expone a los tests del módulo para verificar flags y tamaño de la
/// contraseña sin tocar un JDK real. La contraseña viaja solo en estos
/// argumentos y nunca se imprime.
fn keytool_genkeypair_args(keystore: &Path, password: &str) -> Vec<String> {
    vec![
        "-genkeypair".to_string(),
        "-v".to_string(),
        "-keystore".to_string(),
        keystore.display().to_string(),
        "-alias".to_string(),
        KEY_ALIAS.to_string(),
        "-keyalg".to_string(),
        "RSA".to_string(),
        "-keysize".to_string(),
        "4096".to_string(),
        "-validity".to_string(),
        "10000".to_string(),
        "-storepass".to_string(),
        password.to_string(),
        "-keypass".to_string(),
        password.to_string(),
        "-dname".to_string(),
        "CN=NUI Release, O=nui".to_string(),
    ]
}

/// Ejecuta `keytool` con los argumentos ya construidos.
///
/// La salida de `keytool` se hereda para que el usuario vea el progreso. Los
/// errores NO incluyen los argumentos, para no filtrar la contraseña.
fn run_keytool(keytool: &Path, args: &[String]) -> Result<(), String> {
    let status = Command::new(keytool)
        .args(args)
        .status()
        .map_err(|e| format!("no se pudo ejecutar '{}': {e}", keytool.display()))?;
    if !status.success() {
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "desconocido".to_string());
        return Err(format!(
            "keytool falló al generar el keystore release (exit {code}). \
             Revisá su salida arriba."
        ));
    }
    Ok(())
}

/// Nombre del binario `keytool` según la plataforma.
fn keytool_bin() -> &'static str {
    if crate::env::is_windows() {
        "keytool.exe"
    } else {
        "keytool"
    }
}

/// Busca `keytool`: primero `$JAVA_HOME/bin/keytool`, luego el `PATH`.
fn find_keytool(java_home: Option<&Path>, path_env: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(home) = java_home {
        let candidate = home.join("bin").join(keytool_bin());
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let path_env = path_env?;
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(keytool_bin());
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Genera 32 bytes aleatorios del sistema como 64 dígitos hexadecimales.
fn random_password() -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::io::Read as _;

        let mut bytes = [0u8; 32];
        let mut file = fs::File::open("/dev/urandom")
            .map_err(|e| format!("no se pudo abrir /dev/urandom: {e}"))?;
        file.read_exact(&mut bytes)
            .map_err(|e| format!("no se pudo leer /dev/urandom: {e}"))?;
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
        Ok(out)
    }
    #[cfg(windows)]
    {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|err| format!("generando contraseña: {err}"))?;
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err("la generación de contraseña requiere /dev/urandom (Unix)".to_string())
    }
}

/// Extrae `storePassword` del contenido de `release.properties`.
fn read_store_password(text: &str) -> Result<String, String> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("storePassword=")
            && !value.is_empty()
        {
            return Ok(value.to_string());
        }
    }
    Err(
        "release.properties no declara storePassword; no se puede regenerar el \
         keystore sin la contraseña original."
            .to_string(),
    )
}

/// Escribe `release.properties` con permisos `0600` (Unix).
fn write_properties(properties: &Path, keystore: &Path, password: &str) -> Result<(), String> {
    // En Java `\` es carácter de escape en .properties; se normaliza a `/`
    // para que el archivo sea portable (también en Windows).
    let store_file = keystore.display().to_string().replace('\\', "/");
    let contents = format!(
        "storeFile={}\nstorePassword={}\nkeyAlias={}\nkeyPassword={}\n",
        escape_java_property(&store_file),
        escape_java_property(password),
        escape_java_property(KEY_ALIAS),
        escape_java_property(password),
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(properties)
            .map_err(|e| format!("no se pudo crear {}: {e}", properties.display()))?;
        file.write_all(contents.as_bytes())
            .map_err(|e| format!("no se pudo escribir {}: {e}", properties.display()))?;
        fs::set_permissions(properties, fs::Permissions::from_mode(0o600)).map_err(|e| {
            format!(
                "no se pudieron asignar permisos 0600 a {}: {e}",
                properties.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        {
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(properties)
                .map_err(|err| err.to_string())?;
            crate::win::private(properties)?;
        }
        fs::write(properties, contents)
            .map_err(|e| format!("no se pudo escribir {}: {e}", properties.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_base(label: &str) -> PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "uidectl-signing-{label}-{}-{counter}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// Crea un JDK falso con `bin/keytool` para que la búsqueda lo encuentre
    /// sin ejecutar nada real.
    fn fake_jdk(base: &Path) -> PathBuf {
        let java_home = base.join("fake-jdk");
        let bin = java_home.join("bin");
        fs::create_dir_all(&bin).expect("crear fake jdk");
        fs::write(bin.join(keytool_bin()), b"#!/bin/sh\n").expect("escribir fake keytool");
        java_home
    }

    fn arg_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|arg| arg.as_str() == flag)
            .and_then(|index| args.get(index + 1))
            .map(String::as_str)
    }

    #[test]
    fn primera_vez_genera_keystore_y_propiedades_privadas() {
        let base = temp_base("primera");
        let java_home = fake_jdk(&base);
        let calls = Cell::new(0usize);

        let paths = ensure_release_keystore_at(&base, Some(&java_home), None, |keytool, args| {
            calls.set(calls.get() + 1);
            assert!(keytool.starts_with(&java_home), "{keytool:?}");
            assert_eq!(arg_after(args, "-alias"), Some(KEY_ALIAS));
            assert_eq!(arg_after(args, "-keyalg"), Some("RSA"));
            assert_eq!(arg_after(args, "-keysize"), Some("4096"));
            assert_eq!(arg_after(args, "-validity"), Some("10000"));
            assert_eq!(arg_after(args, "-dname"), Some("CN=NUI Release, O=nui"));
            let storepass = arg_after(args, "-storepass").expect("storepass");
            let keypass = arg_after(args, "-keypass").expect("keypass");
            assert_eq!(storepass, keypass);
            assert_eq!(storepass.len(), 64);
            assert!(storepass.chars().all(|ch| ch.is_ascii_hexdigit()));
            // El generador falso materializa el keystore como haría keytool.
            fs::write(arg_after(args, "-keystore").expect("keystore"), b"fake-jks")
                .expect("crear jks falso");
            Ok(())
        })
        .expect("generar firma");

        assert_eq!(calls.get(), 1);
        assert!(paths.keystore.is_file());
        let props = fs::read_to_string(&paths.properties).expect("leer propiedades");
        assert!(props.contains(&format!(
            "storeFile={}",
            escape_java_property(&paths.keystore.display().to_string().replace('\\', "/"))
        )));
        assert!(props.contains("keyAlias=nui-release"));
        assert!(props.contains("storePassword="));
        assert!(props.contains("keyPassword="));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode(&base), 0o700, "directorio ~/.nui debe ser 0700");
            assert_eq!(mode(&paths.properties), 0o600, "propiedades deben ser 0600");
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn keystore_queda_con_permisos_0600() {
        use std::os::unix::fs::PermissionsExt;

        let base = temp_base("permisos-jks");
        let java_home = fake_jdk(&base);

        let paths = ensure_release_keystore_at(&base, Some(&java_home), None, |_, args| {
            let keystore = arg_after(args, "-keystore").expect("keystore");
            fs::write(keystore, b"fake-jks").expect("crear jks falso");
            // Simula el umask típico de `keytool` (0644) para comprobar que la
            // rutina fuerza 0600 sobre el keystore, no solo sobre las props.
            fs::set_permissions(keystore, fs::Permissions::from_mode(0o644))
                .expect("permisos iniciales");
            Ok(())
        })
        .expect("generar firma");

        let mode = fs::metadata(&paths.keystore)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "el keystore debe ser 0600");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn segunda_vez_es_idempotente_y_no_busca_keytool() {
        let base = temp_base("idempotente");
        let java_home = fake_jdk(&base);
        let paths = ensure_release_keystore_at(&base, Some(&java_home), None, |_, args| {
            fs::write(arg_after(args, "-keystore").expect("keystore"), b"fake-jks")
                .expect("crear jks falso");
            Ok(())
        })
        .expect("primera generación");
        let props_before = fs::read_to_string(&paths.properties).expect("props");

        // Sin JAVA_HOME ni PATH, y con un generador que no debe ejecutarse.
        let segundo = ensure_release_keystore_at(&base, None, None, |_, _| {
            panic!("no debe ejecutar keytool si la firma ya existe")
        })
        .expect("segunda generación idempotente");

        assert_eq!(segundo, paths);
        assert_eq!(
            fs::read_to_string(&paths.properties).expect("props"),
            props_before
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn keystore_sin_propiedades_es_error_honesto() {
        let base = temp_base("sin-props");
        fs::create_dir_all(&base).expect("crear base");
        fs::write(base.join("release.jks"), b"jks").expect("jks");

        let err = ensure_release_keystore_at(&base, None, None, |_, _| Ok(()))
            .expect_err("keystore sin propiedades");
        assert!(err.contains("release.properties"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn keytool_ausente_da_error_accionable() {
        let base = temp_base("sin-keytool");
        let err = ensure_release_keystore_at(
            &base,
            None,
            Some(OsStr::new("/ruta/inexistente/nui-test")),
            |_, _| Ok(()),
        )
        .expect_err("keytool ausente");
        assert_eq!(err, KEYTOOL_MISSING);
        assert!(err.contains("nui setup"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn find_keytool_prefiere_java_home_sobre_path() {
        let base = temp_base("find-keytool");
        let java_home = fake_jdk(&base);
        let other = base.join("otro");
        fs::create_dir_all(&other).expect("otro");
        fs::write(other.join(keytool_bin()), b"#!/bin/sh\n").expect("otro keytool");
        let path_env = other.into_os_string();

        let found = find_keytool(Some(&java_home), Some(&path_env)).expect("keytool");
        assert_eq!(found, java_home.join("bin").join(keytool_bin()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn argumentos_de_keytool_incluyen_todos_los_parametros() {
        let args = keytool_genkeypair_args(Path::new("/home/u/.nui/release.jks"), "abcd");
        assert_eq!(args.first().map(String::as_str), Some("-genkeypair"));
        assert_eq!(
            arg_after(&args, "-keystore"),
            Some("/home/u/.nui/release.jks")
        );
        assert_eq!(arg_after(&args, "-storepass"), Some("abcd"));
        assert_eq!(arg_after(&args, "-keypass"), Some("abcd"));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requiere un JDK local"]
    fn windows_keytool_crea_firma_temporal() {
        let java = crate::env::find_java_home().expect("JDK");
        let base = std::env::temp_dir().join(format!(
            "nui keytool {} {}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&base).unwrap();
        let paths =
            ensure_release_keystore_at(&base, Some(&java), None, run_keytool).expect("firma");
        assert!(paths.keystore.metadata().unwrap().len() > 0);
        let password =
            read_store_password(&fs::read_to_string(&paths.properties).unwrap()).unwrap();
        assert_eq!(password.len(), 64);
        fs::remove_file(paths.keystore).unwrap();
        fs::remove_file(paths.properties).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn password_tiene_32_bytes_en_hex() {
        let password = random_password().expect("generar contraseña");
        assert_eq!(password.len(), 64);
        assert!(password.chars().all(|ch| ch.is_ascii_hexdigit()));
    }

    #[test]
    fn precedencia_de_firma_es_entorno_metadata_default() {
        let project = Path::new("/proyecto");
        let metadata = parse_project_signing_metadata(
            r#"
                [package.metadata.nui.signing]
                keystore = "metadata/release.jks"
                key_alias = "metadata-alias"
            "#,
        )
        .expect("metadata");

        // El entorno gana a metadata para ruta y alias. Los secretos son
        // siempre del entorno y por eso no pueden filtrarse desde el TOML.
        let from_env = resolve_signing_selection(
            project,
            metadata.clone(),
            SigningEnvironment {
                keystore: Some(PathBuf::from("env/release.jks")),
                store_password: Some("store-secret".to_string()),
                key_alias: Some("env-alias".to_string()),
                key_password: Some("key-secret".to_string()),
            },
        )
        .expect("configuración por entorno");
        let SigningSelection::Custom(from_env) = from_env else {
            panic!("se esperaba firma custom");
        };
        assert_eq!(from_env.keystore, project.join("env/release.jks"));
        assert_eq!(from_env.key_alias, "env-alias");
        assert_eq!(from_env.store_password, "store-secret");
        assert_eq!(from_env.key_password, "key-secret");

        // Sin NUI_KEYSTORE/NUI_KEY_ALIAS, metadata gana a los defaults.
        let from_metadata = resolve_signing_selection(
            project,
            metadata,
            SigningEnvironment {
                store_password: Some("store-secret".to_string()),
                key_password: Some("key-secret".to_string()),
                ..SigningEnvironment::default()
            },
        )
        .expect("configuración metadata");
        let SigningSelection::Custom(from_metadata) = from_metadata else {
            panic!("se esperaba firma custom");
        };
        assert_eq!(from_metadata.keystore, project.join("metadata/release.jks"));
        assert_eq!(from_metadata.key_alias, "metadata-alias");

        let default = resolve_signing_selection(
            project,
            ProjectSigningMetadata::default(),
            SigningEnvironment::default(),
        )
        .expect("default");
        assert_eq!(default, SigningSelection::DefaultKeystore);
    }

    #[test]
    fn firma_custom_sin_alias_usa_el_alias_default() {
        let selected = resolve_signing_selection(
            Path::new("/proyecto"),
            ProjectSigningMetadata::default(),
            SigningEnvironment {
                keystore: Some(PathBuf::from("/firma/app.jks")),
                store_password: Some("store-secret".to_string()),
                key_password: Some("key-secret".to_string()),
                ..SigningEnvironment::default()
            },
        )
        .expect("configuración con alias por defecto");
        let SigningSelection::Custom(config) = selected else {
            panic!("se esperaba firma custom");
        };
        assert_eq!(config.key_alias, KEY_ALIAS);
    }

    #[test]
    fn contrasenas_en_metadata_y_configuracion_incompleta_se_rechazan() {
        let error = parse_project_signing_metadata(
            r#"
                [package.metadata.nui.signing]
                keystore = "release.jks"
                store_password = "no-guardar"
            "#,
        )
        .expect_err("las contraseñas no se admiten en Cargo.toml");
        assert!(error.contains("no admite contraseñas"), "{error}");

        let error = resolve_signing_selection(
            Path::new("/proyecto"),
            ProjectSigningMetadata {
                keystore: Some(PathBuf::from("release.jks")),
                key_alias: None,
            },
            SigningEnvironment::default(),
        )
        .expect_err("faltan credenciales");
        assert!(error.contains("NUI_KEYSTORE_PASSWORD"), "{error}");
        assert!(!error.contains("no-guardar"), "{error}");
    }

    #[test]
    fn propiedades_custom_temporales_se_escapan_protegen_y_eliminan() {
        let config = CustomSigningConfig {
            keystore: PathBuf::from("/tmp/clave propia/app.jks"),
            store_password: "store with=chars".to_string(),
            key_alias: "clave#1".to_string(),
            key_password: "päss".to_string(),
        };
        let temporary = write_temporary_properties(&config).expect("crear properties temporal");
        assert!(temporary.path().starts_with(std::env::temp_dir()));
        let text = fs::read_to_string(temporary.path()).expect("leer properties");
        assert!(text.contains(r"storeFile=/tmp/clave propia/app.jks"));
        assert!(text.contains(r"storePassword=store with\=chars"));
        assert!(text.contains(r"keyAlias=clave\#1"));
        assert!(text.contains(r"keyPassword=p\u00E4ss"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(temporary.path())
                    .expect("metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let path = temporary.path().to_path_buf();
        drop(temporary);
        assert!(!path.exists(), "el temporal debe borrarse tras el build");
    }

    /// ZIP mínimo: directorio central con esos nombres y un bloque previo.
    fn zip(names: &[&str], before_directory: &[u8]) -> Vec<u8> {
        let mut bytes = before_directory.to_vec();
        let offset = bytes.len() as u32;
        for name in names {
            let mut header = [0u8; 46];
            header[..4].copy_from_slice(b"PK\x01\x02");
            header[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
            bytes.extend(header);
            bytes.extend(name.as_bytes());
        }
        let length = bytes.len() as u32 - offset;
        let mut end = [0u8; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[12..16].copy_from_slice(&length.to_le_bytes());
        end[16..20].copy_from_slice(&offset.to_le_bytes());
        bytes.extend(end);
        bytes
    }

    fn signed(label: &str, bytes: &[u8]) -> Result<bool, String> {
        let path = std::env::temp_dir().join(format!("uidectl-zip-{label}-{}", std::process::id()));
        fs::write(&path, bytes).expect("escribir ZIP");
        let result = package_is_signed(&path);
        let _ = fs::remove_file(&path);
        result
    }

    #[test]
    fn detecta_la_firma_de_apk_y_aab() {
        let mut block = vec![0u8; 40];
        block.extend(b"APK Sig Block 42");
        assert_eq!(signed("v2", &zip(&["classes.dex"], &block)), Ok(true));
        let jar = zip(&["base/dex/classes.dex", "META-INF/NUI.RSA"], b"datos");
        assert_eq!(signed("jar", &jar), Ok(true));
        assert_eq!(signed("ec", &zip(&["META-INF/a.ec"], b"")), Ok(true));
    }

    #[test]
    fn un_paquete_sin_firma_se_reconoce() {
        let names = ["classes.dex", "META-INF/MANIFEST.MF", "assets/x.rsa"];
        assert_eq!(signed("sin", &zip(&names, &[0; 64])), Ok(false));
    }

    #[test]
    fn un_archivo_danado_no_se_da_por_firmado() {
        assert!(signed("vacio", b"").is_err());
        assert!(signed("texto", b"no es un zip, solo texto suelto").is_err());
        let mut broken = zip(&["a"], b"");
        let end = broken.len() - 6;
        broken[end..end + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(signed("desplazado", &broken).is_err());
    }
}
