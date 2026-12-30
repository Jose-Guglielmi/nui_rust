//! Instalación INTERACTIVA de lo que falte para compilar para Android.
//!
//! `build_plan` construye un plan SOLO con lo que falta en este entorno
//! (cada item re-verifica su condición contra `Env` + filesystem), y
//! `execute` lo recorre pidiendo confirmación al usuario antes de cada item
//! (salvo `--yes`) y respetando `--dry-run`.
//!
//! Decisiones importantes:
//! - Los pasos se representan con [`Step`] (enum) y no con `Vec<Vec<String>>`
//!   puro, porque dos pasos NO son un argv plano:
//!   * [`Step::FeedYes`] lanza el comando con stdin piped y escribe `"y\n"`
//!     en bucle hasta que el proceso cierra (así se aceptan las licencias del
//!     SDK; equivale al `yes | sdkmanager --licenses` de shell).
//!   * [`Step::FeedInput`] escribe una línea fija y cierra stdin (lo que
//!     `avdmanager create avd` espera para la pregunta de profile custom).
//! - Si un paso falla se aborta TODO el plan con un `Err` accionable. Lo que
//!   ya se instaló en items anteriores queda instalado (cada paso es
//!   idempotente de por sí: re-ejecutar `uidectl setup` lo re-verifica).
//! - Un item con `steps` vacío es solo informativo (hint manual); `execute`
//!   lo muestra y lo marca como éxito sin ejecutar nada.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::env::Env;

/// URL del bootstrap de cmdline-tools para macOS.
///
/// Es la "latest" conocida en el QA (build 11076708). Google publica builds
/// nuevos con otros números; si esta URL deja de responder, actualizar el
/// número desde https://developer.android.com/studio#command-line-tools-only
const CMDLINE_TOOLS_URL_MAC: &str =
    "https://dl.google.com/android/repository/commandlinetools-mac-11076708_latest.zip";

/// Target Rust para Android arm64.
const RUST_TARGET: &str = "aarch64-linux-android";

/// Paquetes del SDK que se instalan con `sdkmanager` (pkg, dir relativo al SDK
/// que indica que el paquete ya está presente).
const SDK_PACKAGES: &[(&str, &str)] = &[
    ("platform-tools", "platform-tools"),
    ("platforms;android-35", "platforms/android-35"),
    ("build-tools;34.0.0", "build-tools/34.0.0"),
    ("ndk;27.2.12479018", "ndk/27.2.12479018"),
    ("emulator", "emulator"),
];

/// Imagen de sistema usada para el AVD de pruebas (solo con `--with-avd`,
/// pesa ~1.2 GB).
const SYSTEM_IMAGE: &str = "system-images;android-35;google_apis;arm64-v8a";
const SYSTEM_IMAGE_DIR: &str = "system-images/android-35/google_apis/arm64-v8a";

/// Nombre del AVD que crea `uidectl setup --with-avd`.
const AVD_NAME: &str = "atelier_test";

/// Opciones del instalador.
#[derive(Debug, Clone, Copy, Default)]
pub struct SetupOptions {
    /// No ejecutar nada: solo imprimir los comandos que se ejecutarían.
    pub dry_run: bool,
    /// No pedir confirmación por item (instalar todo).
    pub yes: bool,
    /// Incluir la instalación de la system image + creación del AVD de prueba.
    pub with_avd: bool,
}

/// Un paso del plan. La mayoría son argv plano, pero hay dos pasos ESPECIALES
/// que necesitan stdin piped (ver docs del módulo).
#[derive(Debug, Clone)]
pub enum Step {
    /// Comando normal: argv ejecutado con stdio heredado.
    Argv(Vec<String>),
    /// PASO ESPECIAL (licencias): lanza `argv` con stdin piped y escribe
    /// `"y\n"` en bucle hasta que el proceso cierra la lectura. Es el
    /// equivalente programático de `yes | sdkmanager --licenses`.
    FeedYes(Vec<String>),
    /// PASO ESPECIAL (avdmanager): lanza `argv` con stdin piped, escribe
    /// `input` una vez y cierra (responde la pregunta interactiva).
    FeedInput { argv: Vec<String>, input: String },
}

impl Step {
    /// Representación del argv del paso (para dry-run y errores).
    pub fn argv(&self) -> &[String] {
        match self {
            Step::Argv(a) | Step::FeedYes(a) | Step::FeedInput { argv: a, .. } => a,
        }
    }
}

/// Un item del plan de instalación: qué instala y con qué comandos.
#[derive(Debug, Clone)]
pub struct PlanItem {
    /// Nombre corto (p. ej. "JDK 17").
    pub name: String,
    /// Descripción legible de qué hace y por qué hace falta.
    pub description: String,
    /// Pasos en orden; si uno falla se aborta el plan.
    pub steps: Vec<Step>,
    /// Variables de entorno añadidas a TODOS los pasos del item
    /// (p. ej. `JAVA_HOME` para que `sdkmanager` encuentre el JDK).
    pub env_overrides: Vec<(String, String)>,
    /// Directorio de trabajo opcional para los pasos.
    pub cwd: Option<PathBuf>,
}

/// Resuelve la raíz del SDK para verificar/instalar: la detectada o `None`.
fn sdk_root(env: &Env) -> Option<&Path> {
    env.sdk.as_deref()
}

/// Ruta del `sdkmanager` que usa el plan para licencias, paquetes y
/// `avdmanager`: `env.sdkmanager` si el entorno ya trae uno; si no, la ruta
/// donde este mismo plan lo instalará (`<sdk>/cmdline-tools/latest/bin/sdkmanager`),
/// porque el item de bootstrap de cmdline-tools va ANTES en el plan.
///
/// Cuando no hay ni `env.sdk` ni `env.sdkmanager` se cae a la ruta por
/// defecto del SDK según plataforma (como `env::find_sdk`); el bootstrap
/// creará el directorio si falta.
fn sdkmanager_previsto(env: &Env) -> PathBuf {
    if let Some(sm) = &env.sdkmanager {
        return sm.clone();
    }
    let sdk = env
        .sdk
        .clone()
        .or_else(crate::env::default_sdk_path)
        .unwrap_or_default();
    let name = if crate::env::is_windows() {
        "sdkmanager.bat"
    } else {
        "sdkmanager"
    };
    sdk.join("cmdline-tools")
        .join("latest")
        .join("bin")
        .join(name)
}

/// ¿Está instalado el target Rust de Android? (`rustup target list --installed`).
/// Si `rustup` no existe o el comando falla se asume que falta.
fn rustup_target_installed() -> bool {
    let out = match Command::new("rustup")
        .arg("target")
        .arg("list")
        .arg("--installed")
        .output()
    {
        Ok(o) => o,
        Err(_) => return false,
    };
    if !out.status.success() {
        return false;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|l| l.trim() == RUST_TARGET)
}

/// ¿Está `cargo-ndk` instalado y usable? (`cargo ndk --version`).
fn cargo_ndk_installed() -> bool {
    Command::new("cargo")
        .args(["ndk", "--version"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// ¿Existe el binario en el PATH? (búsqueda tipo `which`, solo std).
fn in_path(bin: &str) -> bool {
    let path = match std::env::var_os("PATH") {
        Some(p) => p,
        None => return false,
    };
    std::env::split_paths(&path).any(|dir| dir.join(bin).is_file())
}

/// Construye el plan de instalación SOLO con lo que falta en este entorno.
///
/// Orden: target Rust → cargo-ndk → JDK 17 → bootstrap cmdline-tools →
/// licencias → paquetes del SDK → (opcional) system image + AVD.
pub fn build_plan(env: &Env, opts: &SetupOptions) -> Vec<PlanItem> {
    let mut plan = Vec::new();

    // 1. Target Rust aarch64-linux-android.
    if !rustup_target_installed() {
        plan.push(PlanItem {
            name: "Rust target android".into(),
            description: format!(
                "Añade el target de compilación {RUST_TARGET} a tu toolchain Rust (rustup)."
            ),
            steps: vec![Step::Argv(vec![
                "rustup".into(),
                "target".into(),
                "add".into(),
                RUST_TARGET.into(),
            ])],
            env_overrides: Vec::new(),
            cwd: None,
        });
    }

    // 2. cargo-ndk (ojo: `cargo install` compila varios minutos).
    if !cargo_ndk_installed() {
        plan.push(PlanItem {
            name: "cargo-ndk".into(),
            description: "Instala cargo-ndk, que orquesta la compilación Rust → .so para \
                          Android. AVISO: `cargo install` compila desde fuentes y puede \
                          tardar varios minutos."
                .into(),
            steps: vec![Step::Argv(vec![
                "cargo".into(),
                "install".into(),
                "cargo-ndk".into(),
            ])],
            env_overrides: Vec::new(),
            cwd: None,
        });
    }

    // 3. JDK 17 (requerido por Gradle/AGP para `gradlew`).
    if env.java_home.is_none() {
        let hint = if cfg!(windows) {
            "winget install EclipseAdoptium.Temurin.17.JDK y configurar JAVA_HOME en Windows"
        } else {
            "export JAVA_HOME=/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home \
                     (en Intel: /usr/local/opt/...)"
        };
        if crate::env::is_mac() {
            plan.push(PlanItem {
                name: "JDK 17".into(),
                description: format!(
                    "Instala openjdk@17 de Homebrew (requerido por Gradle 8.9/AGP 8.7.x). \
                     Tras instalar, añade a tu perfil de shell: {hint}"
                ),
                steps: vec![
                    Step::Argv(vec!["brew".into(), "install".into(), "openjdk@17".into()]),
                    // Paso de hint: no modifica nada, solo recuerda el export
                    // (un `export` de shell no puede ejecutarse como argv).
                    Step::Argv(vec!["echo".into(), format!("Recuerda añadir: {hint}")]),
                ],
                env_overrides: Vec::new(),
                cwd: None,
            });
        } else {
            // No-mac: no asumimos gestor de paquetes; solo hint manual.
            plan.push(PlanItem {
                name: "JDK 17 (manual)".into(),
                description: format!(
                    "Instala un JDK 17 con el gestor de paquetes de tu sistema y exporta \
                     JAVA_HOME. Hint: {hint}"
                ),
                steps: Vec::new(),
                env_overrides: Vec::new(),
                cwd: None,
            });
        }
    }

    // Override de JAVA_HOME para los comandos del SDK (sdkmanager/avdmanager).
    let java_override: Vec<(String, String)> = env
        .java_home
        .as_ref()
        .map(|j| vec![("JAVA_HOME".into(), j.to_string_lossy().into_owned())])
        .unwrap_or_default();

    // 4. Bootstrap de cmdline-tools (si NO hay sdkmanager).
    if env.sdkmanager.is_none() {
        if crate::env::is_mac() {
            // Necesitamos saber dónde instalar: la SDK detectada o su default.
            let sdk = sdk_root(env)
                .map(Path::to_path_buf)
                .or_else(crate::env::find_sdk);
            if let Some(sdk) = sdk {
                if in_path("curl") && in_path("unzip") {
                    let tools_dir = sdk.join("cmdline-tools");
                    let tmpzip = std::env::temp_dir().join("commandlinetools-mac.zip");
                    // El zip trae una carpeta raíz "cmdline-tools"; se descomprime
                    // en $SDK/cmdline-tools y se renombra a "latest" (layout nuevo).
                    plan.push(PlanItem {
                        name: "cmdline-tools".into(),
                        description: format!(
                            "Descarga e instala las Android command-line tools en {} \
                             (crea el dir con mkdir, descarga con curl y descomprime con \
                             unzip; luego renombra cmdline-tools → latest).",
                            tools_dir.display()
                        ),
                        steps: vec![
                            Step::Argv(vec![
                                "mkdir".into(),
                                "-p".into(),
                                tools_dir.to_string_lossy().into_owned(),
                            ]),
                            Step::Argv(vec![
                                "curl".into(),
                                "-L".into(),
                                "-o".into(),
                                tmpzip.to_string_lossy().into_owned(),
                                CMDLINE_TOOLS_URL_MAC.into(),
                            ]),
                            Step::Argv(vec![
                                "unzip".into(),
                                "-q".into(),
                                "-o".into(),
                                tmpzip.to_string_lossy().into_owned(),
                                "-d".into(),
                                tools_dir.to_string_lossy().into_owned(),
                            ]),
                            Step::Argv(vec![
                                "mv".into(),
                                tools_dir
                                    .join("cmdline-tools")
                                    .to_string_lossy()
                                    .into_owned(),
                                tools_dir.join("latest").to_string_lossy().into_owned(),
                            ]),
                        ],
                        env_overrides: java_override.clone(),
                        cwd: None,
                    });
                } else {
                    // Sin curl/unzip no podemos bootstrappear: hint manual.
                    plan.push(PlanItem {
                        name: "cmdline-tools (manual)".into(),
                        description: format!(
                            "No se encontró curl o unzip en el PATH. Instala \
                             command-line-tools a mano desde \
                             https://developer.android.com/studio#command-line-tools-only \
                             y descomprime en el SDK para tener sdkmanager. URL usada por \
                             nui: {CMDLINE_TOOLS_URL_MAC}"
                        ),
                        steps: Vec::new(),
                        env_overrides: Vec::new(),
                        cwd: None,
                    });
                }
            } else {
                plan.push(PlanItem {
                    name: "cmdline-tools (manual)".into(),
                    description: "No se detectó la raíz del SDK ($ANDROID_HOME). Crea el \
                                  directorio del SDK, exporta ANDROID_HOME y re-ejecuta \
                                  `nui setup` para bootstrappear cmdline-tools."
                        .into(),
                    steps: Vec::new(),
                    env_overrides: Vec::new(),
                    cwd: None,
                });
            }
        } else {
            plan.push(PlanItem {
                name: "cmdline-tools (manual)".into(),
                description: if cfg!(windows) {
                    "Descargá commandlinetools-win desde https://developer.android.com/studio#command-line-tools-only e instalá sdkmanager.bat bajo %LOCALAPPDATA%\\Android\\Sdk\\cmdline-tools\\latest\\bin".into()
                } else { format!(
                    "No hay sdkmanager en este sistema. Descarga command-line-tools desde \
                     https://developer.android.com/studio#command-line-tools-only y \
                     descomprime en tu SDK (mac usa la URL: {CMDLINE_TOOLS_URL_MAC})."
                ) },
                steps: Vec::new(),
                env_overrides: Vec::new(),
                cwd: None,
            });
        }
    }

    // 5. Licencias del SDK (se aceptan cuando falta el archivo de aceptación;
    // el sdkmanager a usar es el previsto: el detectado o el que este plan
    // instalará con el paso de bootstrap, que va ANTES en el plan).
    let licenses_missing = match sdk_root(env) {
        Some(sdk) => !sdk.join("licenses").join("android-sdk-license").exists(),
        // Sin raíz de SDK no podemos verificarlo: se incluye igual, el
        // bootstrap crea el directorio y el sdkmanager previsto aceptará las
        // licencias allí.
        None => true,
    };
    if licenses_missing {
        let sm = sdkmanager_previsto(env);
        plan.push(PlanItem {
            name: "Licencias del SDK".into(),
            description: "Acepta las licencias del Android SDK. Es un PASO ESPECIAL: \
                          nui lanza sdkmanager --licenses con stdin piped y escribe \
                          \"y\\n\" en bucle hasta terminar (equivale a `yes | sdkmanager \
                          --licenses`)."
                .into(),
            steps: vec![Step::FeedYes(vec![
                sm.to_string_lossy().into_owned(),
                "--licenses".into(),
            ])],
            env_overrides: java_override.clone(),
            cwd: None,
        });
    }

    // 6. Paquetes del SDK (un item por paquete que falte; el sdkmanager a usar es
    // el previsto, igual que las licencias: el detectado o el que instalará el
    // paso de bootstrap, que va antes en el plan).
    let sm = sdkmanager_previsto(env);
    let sm_str = sm.to_string_lossy().into_owned();
    for (pkg, rel_dir) in SDK_PACKAGES {
        let present = sdk_root(env)
            .map(|sdk| sdk.join(rel_dir).exists())
            .unwrap_or(false);
        if present {
            continue;
        }
        plan.push(PlanItem {
            name: format!("SDK: {pkg}"),
            description: format!(
                "Instala el paquete `{pkg}` del SDK con sdkmanager \
                 (se salta si ya existe el dir `{rel_dir}`)."
            ),
            steps: vec![Step::Argv(vec![
                sm_str.clone(),
                "--install".into(),
                (*pkg).into(),
            ])],
            env_overrides: java_override.clone(),
            cwd: None,
        });
    }

    // 7. System image + AVD de pruebas (solo con --with-avd).
    //
    // Decisión documentada: si la system image YA está descargada NO se
    // reinstala (se omite ese paso), pero el AVD se crea igualmente si la
    // lista de AVDs está vacía — descargar la imagen y crear el AVD son
    // condiciones independientes.
    //
    // Orden del plan: el bootstrap de cmdline-tools va antes (item 4), así que
    // cuando no hay sdkmanager detectado se usa la ruta que instalará el
    // bootstrap (`<sdk>/cmdline-tools/latest/bin/sdkmanager`) y avdmanager es
    // su hermano en `bin/`.
    if opts.with_avd && env.avds.is_empty() {
        let sm_previsto = sdkmanager_previsto(env);
        // avdmanager vive junto a sdkmanager (mismo dir bin/).
        let avdmanager = sm_previsto.parent().map(|bin| {
            bin.join(if crate::env::is_windows() {
                "avdmanager.bat"
            } else {
                "avdmanager"
            })
        });
        let image_present = sdk_root(env)
            .map(|sdk| sdk.join(SYSTEM_IMAGE_DIR).exists())
            .unwrap_or(false);
        let mut steps = Vec::new();
        if !image_present {
            steps.push(Step::Argv(vec![
                sm_previsto.to_string_lossy().into_owned(),
                "--install".into(),
                SYSTEM_IMAGE.into(),
            ]));
        }
        match avdmanager {
            Some(avdmanager) if avdmanager.exists() => {
                steps.push(Step::FeedInput {
                    argv: vec![
                        avdmanager.to_string_lossy().into_owned(),
                        "create".into(),
                        "avd".into(),
                        "-n".into(),
                        AVD_NAME.into(),
                        "-k".into(),
                        SYSTEM_IMAGE.into(),
                        "-d".into(),
                        "pixel_6".into(),
                    ],
                    // avdmanager pregunta "Do you wish to create a custom
                    // hardware profile? [no]": respondemos "no" y cerramos.
                    input: "no\n".into(),
                });
                plan.push(PlanItem {
                    name: format!("AVD {AVD_NAME}"),
                    description: format!(
                        "Crea el emulador de pruebas `{AVD_NAME}` (Pixel 6 con \
                         android-35/google_apis arm64-v8a).{} Si la system image no está \
                         descargada se instala antes (~1.2 GB).",
                        if image_present {
                            " La system image ya existe: no se reinstala."
                        } else {
                            ""
                        }
                    ),
                    steps,
                    env_overrides: java_override.clone(),
                    cwd: None,
                });
            }
            _ => {
                // avdmanager no está (aún) instalado: item informativo, igual
                // que "cmdline-tools (manual)". El bootstrap de cmdline-tools
                // (antes en el plan) lo crea junto con sdkmanager.
                let avdmanager_display = avdmanager
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<sdkmanager>".into());
                plan.push(PlanItem {
                    name: format!("AVD {AVD_NAME} (manual)"),
                    description: format!(
                        "No se encontró avdmanager en {avdmanager_display}. \
                         Tras instalar cmdline-tools, crea el AVD manualmente: \
                         avdmanager create avd -n {AVD_NAME} -k \"{SYSTEM_IMAGE}\" -d pixel_6"
                    ),
                    steps: Vec::new(),
                    env_overrides: Vec::new(),
                    cwd: None,
                });
            }
        }
    }

    plan
}

/// Pregunta al usuario si instalar este item. Imprime nombre + descripción,
/// lee una línea de stdin y decide: `y`/`s` = sí; CUALQUIER otra cosa
/// (incluida línea vacía/enter) = no (default N).
pub fn prompt_install(item: &PlanItem) -> bool {
    println!();
    println!("▶ {} — {}", item.name, item.description);
    print!("¿instalar? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim(), "y" | "Y" | "s" | "S")
}

/// Ejecuta un paso y devuelve Ok(()) si terminó con código 0.
/// - `Argv`: stdio heredado (el usuario ve la salida en vivo).
/// - `FeedYes`: stdin piped con "y\\n" en bucle (hilo dedicado); stdout/stderr heredados.
/// - `FeedInput`: stdin piped con `input` escrito una vez; stdout/stderr heredados.
fn run_step(step: &Step, overrides: &[(String, String)], cwd: Option<&Path>) -> Result<(), String> {
    let argv = step.argv();
    let (program, args) = argv.split_first().ok_or("paso sin comando (argv vacío)")?;
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (k, v) in overrides {
        cmd.env(k, v);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    let status = match step {
        Step::Argv(_) => cmd
            .status()
            .map_err(|e| format!("no se pudo lanzar `{program}`: {e}. ¿Está en el PATH?"))?,
        Step::FeedYes(_) => {
            let mut child = cmd
                .stdin(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| format!("no se pudo lanzar `{program}`: {e}. ¿Está en el PATH?"))?;
            // Hilo dedicado: escribe "y\n" sin parar hasta que el lector del
            // proceso hijo cierre el pipe (entonces write falla y corta).
            let mut stdin = child.stdin.take().expect("stdin recién piped");
            let writer = std::thread::spawn(move || {
                let y = b"y\n";
                while stdin.write_all(y).and_then(|_| stdin.flush()).is_ok() {}
            });
            let status = child
                .wait()
                .map_err(|e| format!("error esperando a `{program}`: {e}"))?;
            // El write ya habrá fallado al cerrar el pipe; solo sincronizamos.
            let _ = writer.join();
            status
        }
        Step::FeedInput { input, .. } => {
            let mut child = cmd
                .stdin(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| format!("no se pudo lanzar `{program}`: {e}. ¿Está en el PATH?"))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(input.as_bytes());
                let _ = stdin.flush();
                // Drop cierra stdin → avdmanager continúa con el default.
            }
            child
                .wait()
                .map_err(|e| format!("error esperando a `{program}`: {e}"))?
        }
    };

    if status.success() {
        Ok(())
    } else {
        Err(match status.code() {
            Some(c) => format!("el paso `{}` terminó con código {c}", argv.join(" ")),
            None => format!(
                "el paso `{}` fue interrumpido por una señal",
                argv.join(" ")
            ),
        })
    }
}

/// Ejecuta el plan de instalación.
///
/// - `dry_run`: imprime `[dry-run] <argv>` por paso sin ejecutar nada.
/// - `!yes`: pide confirmación por item ([`prompt_install`]); si el usuario
///   declina, el item se marca como no instalado y se continúa con el resto.
/// - Si un paso falla se devuelve `Err` accionable y se ABORTA el plan. Lo ya
///   instalado queda instalado; re-ejecutar `uidectl setup` re-verifica y
///   continúa desde donde quedó (cada item se salta si ya está satisfecho).
///
/// Devuelve `(nombre_del_item, instalado)` para el resumen final.
pub fn execute(plan: &[PlanItem], opts: &SetupOptions) -> Result<Vec<(String, bool)>, String> {
    let mut results = Vec::new();

    for item in plan {
        println!();
        println!("▶ {} — {}", item.name, item.description);

        // Confirmación (no en dry-run ni con --yes).
        if !opts.dry_run && !opts.yes && !prompt_install(item) {
            println!("  ⊘ omitido por el usuario");
            results.push((item.name.clone(), false));
            continue;
        }

        // Item solo-informativo (hint manual): no hay nada que ejecutar.
        if item.steps.is_empty() {
            results.push((item.name.clone(), true));
            continue;
        }

        for step in &item.steps {
            if opts.dry_run {
                println!("  [dry-run] {}", step.argv().join(" "));
                continue;
            }
            if let Err(e) = run_step(step, &item.env_overrides, item.cwd.as_deref()) {
                return Err(format!(
                    "fallo instalando «{}»: {e}. Lo ya instalado queda en su sitio; \
                     resuelve el problema y re-ejecuta `nui setup` para continuar.",
                    item.name
                ));
            }
        }
        results.push((item.name.clone(), true));
    }

    Ok(results)
}

// ============================================================================
// Tests: SOLO lógica pura de build_plan contra `Env` sintéticos + temp dirs.
// Nada instala nada de verdad (no se llama a `execute`).
// Nota: los items 1/2 dependen del host real (rustup/cargo-ndk), así que los
// tests solo afirman sobre ellos de forma condicional (si el check dice que
// falta, el item debe estar; si está, debe omitirse).
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Env sintético con todos los campos en None/vacío.
    fn env_vacio() -> Env {
        Env {
            sdk: None,
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: None,
            sdkmanager: None,
            emulator: None,
            avds: Vec::new(),
        }
    }

    /// Directorio temporal único por test (pid + nombre).
    fn temp_dir(nombre: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("uidectl-setup-{}-{}", std::process::id(), nombre));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("crear temp dir de test");
        d
    }

    /// Crea el path como archivo vacío (creando los padres).
    fn touch(p: &Path) {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("crear padres");
        }
        fs::write(p, b"").expect("crear archivo de test");
    }

    /// Nombres de los items del plan.
    fn nombres(plan: &[PlanItem]) -> Vec<&str> {
        plan.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn env_vacio_plan_completo_sin_avd() {
        let env = env_vacio();
        let plan = build_plan(&env, &SetupOptions::default());
        let names = nombres(&plan);

        // Items basados en fs/env SIEMPRE presentes con un Env vacío:
        assert!(names.contains(&"JDK 17") || names.contains(&"JDK 17 (manual)"));
        assert!(
            names.contains(&"Licencias del SDK"),
            "sin SDK no hay licencias aceptadas"
        );
        assert!(
            names.iter().any(|n| n.starts_with("cmdline-tools")),
            "sin sdkmanager hay que bootstrappear"
        );
        for (pkg, _) in SDK_PACKAGES {
            assert!(
                names.contains(&format!("SDK: {pkg}").as_str()),
                "el paquete {pkg} debe estar en el plan cuando el SDK está vacío"
            );
        }
        // Sin --with-avd NUNCA hay item de AVD.
        assert!(!names.iter().any(|n| n.contains("AVD")));

        // Items dependientes del host (rustup/cargo-ndk): condicional.
        if !rustup_target_installed() {
            assert!(names.contains(&"Rust target android"));
        }
        if !cargo_ndk_installed() {
            assert!(names.contains(&"cargo-ndk"));
        }
    }

    #[test]
    fn env_completo_plan_vacio_o_solo_host() {
        let base = temp_dir("completo");
        let sdk = base.join("sdk");
        // Todo lo que build_plan verifica por fs debe existir:
        touch(&sdk.join("licenses/android-sdk-license"));
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        for (_, rel) in SDK_PACKAGES {
            fs::create_dir_all(sdk.join(rel)).expect("crear dirs de paquetes");
        }
        let java = base.join("jdk17");
        fs::create_dir_all(&java).expect("crear jdk");

        let env = Env {
            sdk: Some(sdk),
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: Some(java),
            sdkmanager: Some(sm),
            emulator: None,
            avds: Vec::new(),
        };
        let plan = build_plan(&env, &SetupOptions::default());
        // Sin --with-avd, el único motivo de no-vacío son los checks del host
        // (rustup target / cargo-ndk), que no son puros.
        for item in &plan {
            assert!(
                item.name == "Rust target android" || item.name == "cargo-ndk",
                "item inesperado con env completo: {}",
                item.name
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn with_avd_y_avds_vacio_incluye_avd() {
        let base = temp_dir("avd");
        let sdk = base.join("sdk");
        // sdkmanager y emulator presentes; system image NO descargada.
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        // avdmanager vive junto a sdkmanager; sin él el item sería manual.
        touch(
            &sdk.join("cmdline-tools/latest/bin").join(if cfg!(windows) {
                "avdmanager.bat"
            } else {
                "avdmanager"
            }),
        );
        touch(&sdk.join("emulator/emulator"));

        let env = Env {
            sdk: Some(sdk.clone()),
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: None,
            sdkmanager: Some(sm.clone()),
            emulator: Some(sdk.join("emulator/emulator")),
            avds: Vec::new(), // sin AVDs
        };
        let plan = build_plan(
            &env,
            &SetupOptions {
                with_avd: true,
                ..Default::default()
            },
        );
        let avd_item = plan
            .iter()
            .find(|i| i.name.contains("AVD"))
            .expect("con --with-avd y sin AVDs debe haber item de AVD");

        // La system image no existe → el primer paso la instala con sdkmanager.
        let first = avd_item.steps[0].argv();
        assert_eq!(first.last().map(String::as_str), Some(SYSTEM_IMAGE));

        // El último paso crea el AVD con avdmanager (junto a sdkmanager) y
        // es un FeedInput con la respuesta "no\n" al profile custom.
        let last = avd_item.steps.last().expect("avd item con pasos");
        let argv = last.argv();
        assert!(argv.contains(&"create".to_string()));
        assert!(argv.contains(&"pixel_6".to_string()));
        match last {
            Step::FeedInput { input, .. } => assert_eq!(input, "no\n"),
            other => panic!("el paso del AVD debe ser FeedInput, era {other:?}"),
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn with_avd_con_system_image_no_reinstala_pero_crea_avd() {
        // Decisión documentada: image presente ⇒ se omite el paso de
        // sdkmanager, pero el AVD se crea igual (condiciones independientes).
        let base = temp_dir("avd2");
        let sdk = base.join("sdk");
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        // avdmanager vive junto a sdkmanager; sin él el item sería manual.
        touch(
            &sdk.join("cmdline-tools/latest/bin").join(if cfg!(windows) {
                "avdmanager.bat"
            } else {
                "avdmanager"
            }),
        );
        touch(&sdk.join("emulator/emulator"));
        fs::create_dir_all(sdk.join(SYSTEM_IMAGE_DIR)).expect("crear system image");

        let env = Env {
            sdk: Some(sdk.clone()),
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: None,
            sdkmanager: Some(sm),
            emulator: Some(sdk.join("emulator/emulator")),
            avds: Vec::new(),
        };
        let plan = build_plan(
            &env,
            &SetupOptions {
                with_avd: true,
                ..Default::default()
            },
        );
        let avd_item = plan
            .iter()
            .find(|i| i.name.contains("AVD"))
            .expect("el AVD se crea aunque la imagen ya exista");
        assert_eq!(
            avd_item.steps.len(),
            1,
            "solo debe estar el paso de crear el AVD"
        );
        assert!(!avd_item.steps[0].argv().iter().any(|a| a == "--install"));
        assert!(
            avd_item.steps[0]
                .argv()
                .iter()
                .any(|a| a.ends_with(if cfg!(windows) {
                    "avdmanager.bat"
                } else {
                    "avdmanager"
                }))
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sin_with_avd_nunca_hay_avd() {
        let base = temp_dir("avd3");
        let sdk = base.join("sdk");
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        let env = Env {
            sdk: Some(sdk.clone()),
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: None,
            sdkmanager: Some(sm),
            emulator: Some(sdk.join("emulator/emulator")),
            avds: Vec::new(),
        };
        let plan = build_plan(&env, &SetupOptions::default());
        assert!(!nombres(&plan).iter().any(|n| n.contains("AVD")));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn licencias_omitidas_si_archivo_existe() {
        let base = temp_dir("lic");
        let sdk = base.join("sdk");
        touch(&sdk.join("licenses/android-sdk-license"));
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        let env = Env {
            sdk: Some(sdk),
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: None,
            sdkmanager: Some(sm),
            emulator: None,
            avds: Vec::new(),
        };
        let plan = build_plan(&env, &SetupOptions::default());
        assert!(!nombres(&plan).contains(&"Licencias del SDK"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn licencias_usan_feedyes() {
        // El paso de licencias NO es un argv plano: debe ser FeedYes.
        let _env = env_vacio();
        let sm = PathBuf::from("/opt/homebrew/bin/sdkmanager");
        let env = Env {
            sdkmanager: Some(sm.clone()),
            ..env_vacio()
        };
        let plan = build_plan(&env, &SetupOptions::default());
        let lic = plan
            .iter()
            .find(|i| i.name == "Licencias del SDK")
            .expect("sin archivo de licencias debe haber item");
        assert_eq!(lic.steps.len(), 1);
        assert!(
            matches!(lic.steps[0], Step::FeedYes(ref a) if a.last().map(String::as_str) == Some("--licenses"))
        );
        assert_eq!(
            lic.env_overrides,
            Vec::new(),
            "sin java_home no hay overrides"
        );
        let _ = sm; // silencia el warning si sm no se usa en algunas plataformas
    }

    #[test]
    fn paquetes_presentes_se_omiten() {
        let base = temp_dir("pkgs");
        let sdk = base.join("sdk");
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        // Solo platform-tools presente; el resto debe aparecer en el plan.
        fs::create_dir_all(sdk.join("platform-tools")).expect("crear platform-tools");
        let env = Env {
            sdk: Some(sdk.clone()),
            adb: Some(sdk.join("platform-tools/adb")),
            platform_tools_version: None,
            ndk: None,
            java_home: None,
            sdkmanager: Some(sm),
            emulator: None,
            avds: Vec::new(),
        };
        let plan = build_plan(&env, &SetupOptions::default());
        let names = nombres(&plan);
        assert!(!names.contains(&"SDK: platform-tools"));
        assert!(names.contains(&"SDK: platforms;android-35"));
        assert!(names.contains(&"SDK: build-tools;34.0.0"));
        assert!(names.contains(&"SDK: ndk;27.2.12479018"));
        assert!(names.contains(&"SDK: emulator"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn paquetes_con_java_home_llevan_override() {
        let base = temp_dir("pkgs2");
        let sdk = base.join("sdk");
        let sm = sdk.join("cmdline-tools/latest/bin/sdkmanager");
        touch(&sm);
        let java = base.join("jdk");
        fs::create_dir_all(&java).expect("crear jdk");
        let env = Env {
            sdk: Some(sdk),
            adb: None,
            platform_tools_version: None,
            ndk: None,
            java_home: Some(java.clone()),
            sdkmanager: Some(sm),
            emulator: None,
            avds: Vec::new(),
        };
        let plan = build_plan(&env, &SetupOptions::default());
        let pkg = plan
            .iter()
            .find(|i| i.name == "SDK: platform-tools")
            .expect("platform-tools debe estar en el plan");
        assert_eq!(
            pkg.env_overrides,
            vec![("JAVA_HOME".to_string(), java.to_string_lossy().into_owned())]
        );
        let _ = fs::remove_dir_all(&base);
    }
}
