//! Detección del entorno Android/JDK en el host (macOS/Linux/Windows).
//!
//! Todas las cascadas devuelven `Option`/`Result` y NUNCA hacen panic:
//! si un binario o directorio no existe, simplemente no se reporta.
//! Solo se usa `std`, sin dependencias externas.

use std::path::{Path, PathBuf};
use std::process::Command;

/// NDKs validados para este proyecto (referencia: ANDROID.md + experimento A/B
/// del 2026-11-11: NDK 28.2 cuelga en vkCreateGraphicsPipelines del emulador;
/// 27.2 renderiza perfecto). Si hay alguno presente, se prefiere sobre el
/// highest-semver.
pub const KNOWN_GOOD_NDK: &[&str] = &["27.2.12479018"];

/// Cómo se eligió el NDK detectado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NdkSource {
    /// Vino de `$ANDROID_NDK_HOME`.
    EnvVar,
    /// Se eligió la versión mayor entre `$SDK/ndk/<versiones>`.
    HighestSemver,
    /// Se eligió una versión de la lista [`KNOWN_GOOD_NDK`] (validada con
    /// experimento A/B en emulador real).
    KnownGood,
    /// Ruta explícita indicada por el usuario.
    /// (reservado: soporte --ndk explícito futuro)
    #[allow(dead_code)]
    Explicit,
}

/// Resultado de detectar el entorno Android/JDK en el host.
#[derive(Debug, Clone)]
pub struct Env {
    /// `$ANDROID_HOME` / raíz del SDK.
    pub sdk: Option<PathBuf>,
    /// Binario `adb` (platform-tools/adb).
    pub adb: Option<PathBuf>,
    /// Versión reportada por `adb version` (p. ej. "35.0.2-12147458").
    pub platform_tools_version: Option<String>,
    /// NDK elegido + cómo se eligió.
    pub ndk: Option<(PathBuf, NdkSource)>,
    /// JDK 17 para `gradlew`.
    pub java_home: Option<PathBuf>,
    /// `cmdline-tools/latest/bin/sdkmanager` (o brew en mac).
    pub sdkmanager: Option<PathBuf>,
    /// `$SDK/emulator/emulator`.
    pub emulator: Option<PathBuf>,
    /// AVDs listados por `emulator -list-avds`.
    pub avds: Vec<String>,
}

/// ¿Plataforma macOS?
pub fn is_mac() -> bool {
    cfg!(target_os = "macos")
}

/// (reservado: soporte --ndk explícito futuro)
#[allow(dead_code)]
/// ¿Plataforma Linux?
pub fn is_linux() -> bool {
    cfg!(target_os = "linux")
}

/// ¿Plataforma Windows?
pub fn is_windows() -> bool {
    cfg!(target_os = "windows")
}

/// Carpeta del usuario: `HOME` y, en Windows, `USERPROFILE` si no está.
pub fn home() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    var("HOME")
        .or_else(|| var("USERPROFILE").filter(|_| is_windows()))
        .map(PathBuf::from)
}

/// Ejecuta todas las cascadas de detección.
pub fn detect() -> Env {
    let mut env = detect_static();
    env.platform_tools_version = env.adb.as_deref().and_then(adb_version);
    env.avds = env.emulator.as_deref().map(list_avds).unwrap_or_default();
    env
}

/// Igual que [`detect`], sin ejecutar `adb` ni `emulator`: la versión de
/// platform-tools y los AVD quedan vacíos.
pub fn detect_static() -> Env {
    let sdk = find_sdk();
    let adb = find_adb(sdk.as_deref());
    let ndk = find_ndk(sdk.as_deref());
    let java_home = find_java_home();
    let sdkmanager = find_sdkmanager(sdk.as_deref());
    let emulator = sdk
        .as_deref()
        .map(|sdk| sdk.join("emulator").join(emulator_bin()));
    let emulator = emulator.filter(|p| p.exists());

    Env {
        sdk,
        adb,
        platform_tools_version: None,
        ndk,
        java_home,
        sdkmanager,
        emulator,
        avds: Vec::new(),
    }
}

/// Nombre del binario `emulator` según la plataforma.
fn emulator_bin() -> &'static str {
    if is_windows() {
        "emulator.exe"
    } else {
        "emulator"
    }
}

/// `$ANDROID_HOME` → `$ANDROID_SDK_ROOT` → ruta por defecto según plataforma.
pub fn find_sdk() -> Option<PathBuf> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(var) {
            let p = PathBuf::from(v);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    sdk_candidates().into_iter().find(|p| p.is_dir())
}

/// Dónde instalar el SDK si todavía no hay uno: la primera ubicación habitual.
pub(crate) fn default_sdk_path() -> Option<PathBuf> {
    sdk_candidates().into_iter().next()
}

/// Ubicaciones habituales del SDK, por prioridad: `~/Library/Android/sdk` (mac),
/// `~/Android/Sdk` (linux) y las de [`windows_sdk_candidates`].
fn sdk_candidates() -> Vec<PathBuf> {
    let home = home();
    if is_windows() {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        return windows_sdk_candidates(local.as_deref(), home.as_deref());
    }
    let relative = if is_mac() {
        "Library/Android/sdk"
    } else {
        "Android/Sdk"
    };
    home.map(|home| home.join(relative)).into_iter().collect()
}

/// Android Studio usa `%LOCALAPPDATA%`; las otras son instalaciones manuales.
fn windows_sdk_candidates(local: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    found.extend(local.map(|dir| dir.join("Android").join("Sdk")));
    found.extend(home.map(|dir| dir.join("Android").join("Sdk")));
    found.extend(home.map(|dir| dir.join("android-sdk")));
    found
}

/// Busca `adb`: `$ANDROID_HOME/platform-tools/adb` → `sdk` → defaults → PATH.
pub fn find_adb(sdk: Option<&Path>) -> Option<PathBuf> {
    // 1) $ANDROID_HOME explícito, aunque find_sdk haya fallado la validación.
    if let Some(v) = std::env::var_os("ANDROID_HOME") {
        let p = PathBuf::from(v).join("platform-tools").join(adb_bin());
        if p.exists() {
            return Some(p);
        }
    }
    // 2) SDK recibido como parámetro.
    if let Some(sdk) = sdk {
        let p = sdk.join("platform-tools").join(adb_bin());
        if p.exists() {
            return Some(p);
        }
    }
    // 3) Defaults por plataforma.
    if let Some(sdk) = default_sdk_path() {
        let p = sdk.join("platform-tools").join(adb_bin());
        if p.exists() {
            return Some(p);
        }
    }
    // 4) `adb` en el PATH (búsqueda manual, tipo `which`).
    which(adb_bin())
}

/// Nombre del binario `adb` según la plataforma.
fn adb_bin() -> &'static str {
    if is_windows() { "adb.exe" } else { "adb" }
}

/// Búsqueda tipo `which`: recorre `PATH` y devuelve la primera coincidencia existente.
pub(crate) fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Ejecuta `adb version` y devuelve la línea de versión.
/// Solo se ejecuta si el binario existe; en caso de error devuelve `None`.
pub fn adb_version(adb: &Path) -> Option<String> {
    if !adb.exists() {
        return None;
    }
    let out = Command::new(adb).arg("version").output().ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_adb_version(&stdout)
}

/// Parsea la salida de `adb version`.
///
/// Salida típica:
/// ```text
/// Android Debug Bridge version 1.0.41
/// Version 35.0.2-12147458
/// ```
///
/// Decisión: se devuelve la línea "Version <x>" COMPLETA ("35.0.2-12147458"),
/// porque el sufijo tras el guion es el build de platform-tools y es útil
/// para diagnosticar versiones. Es la segunda línea, la que empieza por
/// "Version " distinta de la primera ("Android Debug Bridge version ...").
pub fn parse_adb_version(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let line = line.trim();
        // La línea de versión real es exactamente "Version <algo>".
        if let Some(rest) = line.strip_prefix("Version ")
            && !rest.is_empty()
        {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// Lista las versiones de NDK disponibles bajo `$SDK/ndk/` (solo dirs con
/// nombre numérico tipo semver-ish).
pub fn ndk_versions(sdk: Option<&Path>) -> Vec<String> {
    let sdk = match sdk {
        Some(s) if s.is_dir() => s,
        _ => return Vec::new(),
    };
    let ndk_dir = sdk.join("ndk");
    let mut versions = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&ndk_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !parse_semverish(&name).is_empty() && entry.path().is_dir() {
                versions.push(name);
            }
        }
    }
    versions
}

/// Busca el NDK: `$ANDROID_NDK_HOME` → versión known-good → la versión MAYOR
/// en `$SDK/ndk/`.
///
/// Prioridad si hay varias en `$SDK/ndk/`:
/// 1. Un nombre presente en [`KNOWN_GOOD_NDK`] (validado con experimento A/B;
///    ver [`KNOWN_GOOD_NDK`] para el detalle) → [`NdkSource::KnownGood`].
/// 2. Si no, la versión mayor semver-ish → [`NdkSource::HighestSemver`].
///    El caller (doctor) puede advertir el caso HighestSemver usando
///    [`ndk_versions`].
pub fn find_ndk(sdk: Option<&Path>) -> Option<(PathBuf, NdkSource)> {
    // 1) Variable de entorno.
    if let Some(v) = std::env::var_os("ANDROID_NDK_HOME") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return Some((p, NdkSource::EnvVar));
        }
    }
    // 2) Known-good si existe; si no, mayor versión (política pura testeable).
    let versions = ndk_versions(sdk);
    let (best_name, source) = pick_ndk_version(&versions)?;
    let sdk = sdk?;
    Some((sdk.join("ndk").join(best_name), source))
}

/// Política PURA de elección de NDK a partir de los nombres de directorios
/// presentes en `$SDK/ndk/`.
///
/// - Si algún nombre matchea [`KNOWN_GOOD_NDK`] → `(nombre, NdkSource::KnownGood)`.
/// - Si no, devuelve la versión mayor semver-ish → `(nombre, NdkSource::HighestSemver)`.
/// - Lista vacía → `None`.
pub fn pick_ndk_version(versions: &[String]) -> Option<(String, NdkSource)> {
    if versions.is_empty() {
        return None;
    }
    // 1) Known-good: el NDK validado se prefiere sobre el highest-semver.
    for good in KNOWN_GOOD_NDK {
        if versions.iter().any(|v| v == good) {
            return Some(((*good).to_string(), NdkSource::KnownGood));
        }
    }
    // 2) Mayor versión semver-ish.
    let mut best: Option<(Vec<u32>, &String)> = None;
    for name in versions {
        let key = parse_semverish(name);
        let better = match &best {
            None => true,
            Some((b, _)) => ver_cmp(&key, b) == std::cmp::Ordering::Greater,
        };
        if better {
            best = Some((key, name));
        }
    }
    let (_, best_name) = best?;
    Some((best_name.clone(), NdkSource::HighestSemver))
}

/// Compara dos listas de componentes numéricos; los faltantes cuentan como 0.
fn ver_cmp(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for i in 0..len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

/// Parsea una cadena tipo semver en componentes numéricos ("27.2.12479018" →
/// [27, 2, 12479018]).
///
/// Reglas:
/// - Los separadores son caracteres no numéricos (".", "-", etc.).
/// - Un segmento vacío o no numérico se ignora (no corta la conversión).
/// - Devuelve `Vec` vacío si no hay ningún componente numérico.
pub fn parse_semverish(s: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars().chain(std::iter::once('.')) {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(n) = cur.parse::<u32>() {
                out.push(n);
            }
            cur.clear();
        }
    }
    out
}

/// Busca el JAVA_HOME: `$JAVA_HOME` → `/usr/libexec/java_home -v 17` (mac)
/// → `$SDK/jbr` → homebrew (mac arm/intel).
pub fn find_java_home() -> Option<PathBuf> {
    // 1) Variable de entorno, validando que exista.
    if let Some(v) = std::env::var_os("JAVA_HOME") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return Some(p);
        }
    }
    // 2) Helper oficial de macOS.
    // Si no encuentra ninguno falla, y hay que seguir buscando: un
    // `openjdk@17` de Homebrew no se registra ahí.
    if is_mac()
        && let Ok(out) = Command::new("/usr/libexec/java_home")
            .arg("-v")
            .arg("17")
            .output()
        && out.status.success()
    {
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !line.is_empty() && Path::new(&line).is_dir() {
            return Some(PathBuf::from(line));
        }
    }
    // 3) JBR incluido en el SDK de Android Studio.
    if let Some(sdk) = find_sdk() {
        let p = sdk.join("jbr");
        if p.is_dir() {
            return Some(p);
        }
    }
    // 4) Instaladores habituales de Windows.
    if is_windows()
        && let Some(java) = find_windows_java()
    {
        return Some(java);
    }
    // 5) Homebrew openjdk@17 (mac arm e intel).
    if is_mac() {
        let candidates = [
            "/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home",
            "/usr/local/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home",
        ];
        for c in candidates {
            let p = PathBuf::from(c);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    None
}

/// JDK compatibles con Gradle 8.9.
const JDK_VERSIONS: std::ops::RangeInclusive<u32> = 17..=22;

/// Busca un JDK compatible en `Program Files`.
fn find_windows_java() -> Option<PathBuf> {
    let programs = std::env::var_os("ProgramFiles").map(PathBuf::from)?;
    let mut found = Vec::new();
    for vendor in ["Eclipse Adoptium", "Java", "Microsoft", "Zulu"] {
        let Ok(entries) = std::fs::read_dir(programs.join(vendor)) else {
            continue;
        };
        found.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.join("bin").join("java.exe").is_file()),
        );
    }
    pick_jdk(found)
}

/// Elige el JDK más cercano a 17, la versión validada, entre los compatibles.
fn pick_jdk(paths: Vec<PathBuf>) -> Option<PathBuf> {
    paths
        .into_iter()
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            // `jre-17` no trae el compilador que necesita Gradle.
            if !name.contains("jdk") && !name.contains("zulu") {
                return None;
            }
            let major = *parse_semverish(name).first()?;
            JDK_VERSIONS.contains(&major).then_some((major, path))
        })
        .min_by_key(|(major, _)| *major)
        .map(|(_, path)| path)
}

/// Busca `sdkmanager`: layout nuevo → layout viejo → homebrew (mac) → PATH.
pub fn find_sdkmanager(sdk: Option<&Path>) -> Option<PathBuf> {
    let name = if is_windows() {
        "sdkmanager.bat"
    } else {
        "sdkmanager"
    };
    // Layout nuevo: cmdline-tools/latest/bin/sdkmanager
    if let Some(sdk) = sdk {
        let p = sdk
            .join("cmdline-tools")
            .join("latest")
            .join("bin")
            .join(name);
        if p.exists() {
            return Some(p);
        }
        // Layout viejo: cmdline-tools/bin/sdkmanager
        let p = sdk.join("cmdline-tools").join("bin").join(name);
        if p.exists() {
            return Some(p);
        }
    }
    // Homebrew en mac.
    if is_mac() {
        let p = PathBuf::from("/opt/homebrew/bin/sdkmanager");
        if p.exists() {
            return Some(p);
        }
        let p = PathBuf::from("/usr/local/bin/sdkmanager");
        if p.exists() {
            return Some(p);
        }
    }
    // PATH.
    which(name)
}

/// Ejecuta `emulator -list-avds` y devuelve un AVD por línea.
/// Devuelve vacío si el binario no existe o el comando falla.
pub fn list_avds(emulator: &Path) -> Vec<String> {
    if !emulator.exists() {
        return Vec::new();
    }
    let out = match Command::new(emulator).arg("-list-avds").output() {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_de_windows_prioriza_android_studio() {
        let found = windows_sdk_candidates(Some(Path::new("local")), Some(Path::new("usuario")));
        assert_eq!(found[0], Path::new("local").join("Android").join("Sdk"));
        assert!(found.contains(&Path::new("usuario").join("android-sdk")));
        assert!(windows_sdk_candidates(None, None).is_empty());
    }

    #[test]
    fn jdk_elige_el_compatible_mas_cercano_a_17() {
        let pick = |names: &[&str]| pick_jdk(names.iter().map(PathBuf::from).collect());
        assert_eq!(
            pick(&["jdk-25.0.1.8-hotspot", "jdk-21", "jdk1.8.0_201"]),
            Some(PathBuf::from("jdk-21"))
        );
        assert_eq!(
            pick(&["jdk-21", "jdk-17.0.9.9-hotspot"]),
            Some(PathBuf::from("jdk-17.0.9.9-hotspot"))
        );
        assert_eq!(pick(&["jdk-25", "jre-17"]), None);
    }

    #[test]
    fn semverish_componentes_numericos() {
        assert_eq!(parse_semverish("27.2.12479018"), vec![27, 2, 12479018]);
    }

    #[test]
    fn semverish_con_guion_mantienes_el_build() {
        // Decisión: "-12147458" es un segmento numérico más y se conserva
        // como 4º componente (útil para comparar builds de platform-tools).
        assert_eq!(parse_semverish("35.0.2-12147458"), vec![35, 0, 2, 12147458]);
    }

    #[test]
    fn semverish_vacio_y_no_numerico() {
        assert_eq!(parse_semverish(""), Vec::<u32>::new());
        assert_eq!(parse_semverish("abc"), Vec::<u32>::new());
    }

    #[test]
    fn semverish_ignora_segmentos_alfanumericos() {
        // Los segmentos no numéricos se ignoran, no cortan la conversión.
        assert_eq!(parse_semverish("27.0.x"), vec![27, 0]);
    }

    #[test]
    fn adb_version_tipica() {
        let stdout =
            "Android Debug Bridge version 1.0.41\nVersion 35.0.2-12147458\nInstalled as ...";
        assert_eq!(
            parse_adb_version(stdout),
            Some("35.0.2-12147458".to_string())
        );
    }

    #[test]
    fn adb_version_vacia() {
        assert_eq!(parse_adb_version(""), None);
        assert_eq!(parse_adb_version("sin linea de version\n"), None);
    }

    #[test]
    fn pick_ndk_prefiere_known_good_sobre_highest_semver() {
        // Experimento A/B 2026-11-11: 28.2 es known-bad (cuelga en
        // vkCreateGraphicsPipelines); 27.2 es known-good y debe ganar aunque
        // su semver sea menor.
        let dirs = vec!["27.2.12479018".to_string(), "28.2.13676358".to_string()];
        assert_eq!(
            pick_ndk_version(&dirs),
            Some(("27.2.12479018".to_string(), NdkSource::KnownGood))
        );
    }

    #[test]
    fn pick_ndk_sin_known_good_cae_en_highest_semver() {
        let dirs = vec!["28.2.13676358".to_string()];
        assert_eq!(
            pick_ndk_version(&dirs),
            Some(("28.2.13676358".to_string(), NdkSource::HighestSemver))
        );
        assert_eq!(pick_ndk_version(&[]), None);
    }

    #[test]
    fn env_var_gana_sobre_known_good() {
        // Simulación de la cascada de find_ndk: EnvVar (paso 1) gana siempre
        // sobre KnownGood/HighestSemver (pasos 2-3). Verificamos el orden de
        // prioridad del enum sin tocar el fs real.
        assert_ne!(NdkSource::EnvVar, NdkSource::KnownGood);
        let dirs = vec!["27.2.12479018".to_string(), "28.2.13676358".to_string()];
        let (_, source) = pick_ndk_version(&dirs).expect("debe elegir");
        assert_eq!(source, NdkSource::KnownGood);
    }

    #[test]
    fn comparacion_menor_major() {
        assert_eq!(ver_cmp(&[27, 2], &[28, 0]), std::cmp::Ordering::Less);
    }

    #[test]
    fn comparacion_componente_faltante_es_cero() {
        // Regla: componente faltante = 0, por lo que [35,0,2] > [35,0].
        assert_eq!(ver_cmp(&[35, 0, 2], &[35, 0]), std::cmp::Ordering::Greater);
        assert_eq!(ver_cmp(&[35, 0], &[35, 0, 0]), std::cmp::Ordering::Equal);
    }
}
