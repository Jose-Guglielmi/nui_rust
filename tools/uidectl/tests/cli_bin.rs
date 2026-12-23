//! El ejecutable `nui` real, con herramientas falsas que anotan cada llamada.
//!
//! No compila apps, no abre ventanas y no usa dispositivos: `cargo` y `adb` son
//! guiones de prueba, y HOME, SDK y NDK son carpetas temporales.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct World {
    base: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

struct Output {
    code: i32,
    stdout: String,
    all: String,
}

fn script(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().expect("carpeta")).expect("crear carpeta");
    fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("escribir guion");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("permisos");
}

impl World {
    /// Equipo completo: Cargo, SDK, NDK, JDK y cargo-ndk, todos falsos.
    fn new(label: &str) -> World {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base =
            std::env::temp_dir().join(format!("nui bin {label} ñ-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["home", "work", "ndk", "java/bin"] {
            fs::create_dir_all(base.join(dir)).expect("crear carpeta");
        }
        let world = World {
            base: fs::canonicalize(&base).expect("ruta canónica"),
        };
        let calls = world.base.join("calls");
        fs::write(&calls, "").expect("registro");
        // `cargo metadata` es de solo lectura y se delega en el Cargo real.
        let real = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        script(
            &world.base.join("bin/cargo"),
            &format!(
                "[ \"$1\" = metadata ] && exec '{real}' \"$@\"\necho \"cargo $*\" >> '{}'\nexit 1",
                calls.display()
            ),
        );
        script(&world.base.join("bin/cargo-ndk"), "exit 0");
        script(&world.base.join("java/bin/java"), "exit 0");
        world.devices("");
        world
    }

    /// Define lo que responde `adb devices`.
    fn devices(&self, list: &str) {
        script(
            &self.base.join("sdk/platform-tools/adb"),
            &format!(
                "echo \"adb $*\" >> '{}'\ncase \"$*\" in\n  devices*) printf 'List of devices \
                 attached\\n{list}\\n';;\n  version) echo 'Version 35.0.2-1';;\n  *getprop*) echo \
                 arm64-v8a;;\n  *) exit 1;;\nesac",
                self.base.join("calls").display()
            ),
        );
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.base.join("calls")).expect("registro")
    }

    fn command(&self, dir: &Path, line: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nui"));
        command
            .args(line.split_whitespace())
            .current_dir(dir)
            .env_clear()
            .env("HOME", self.base.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.base.join("bin").display()),
            )
            .env("ANDROID_HOME", self.base.join("sdk"))
            .env("ANDROID_NDK_HOME", self.base.join("ndk"))
            .env("JAVA_HOME", self.base.join("java"))
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::null());
        // El Cargo real necesita su propia configuración, no el HOME falso.
        for name in ["CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
    }

    fn run_command(&self, mut command: Command) -> Output {
        let output = command.output().expect("ejecutar nui");
        let stdout = String::from_utf8(output.stdout).expect("UTF-8");
        let stderr = String::from_utf8(output.stderr).expect("UTF-8");
        Output {
            code: output.status.code().unwrap_or(-1),
            all: format!("{stdout}{stderr}"),
            stdout,
        }
    }

    fn nui(&self, dir: &Path, line: &str) -> Output {
        self.run_command(self.command(dir, line))
    }

    /// Crea una app y devuelve su carpeta.
    fn app(&self, name: &str) -> PathBuf {
        let created = self.nui(&self.base.join("work"), &format!("new {name}"));
        assert_eq!(created.code, 0, "{}", created.all);
        self.base.join("work").join(name)
    }
}

const CREATED: &str = "\
NUI

✓ Proyecto creado
✓ Aplicación Rust configurada
✓ Android configurado
✓ Escritorio configurado

Para comenzar:

";

#[test]
fn new_muestra_solo_lo_necesario() {
    let world = World::new("new");
    let output = world.nui(&world.base.join("work"), "new tienda");
    assert_eq!(output.code, 0, "{}", output.all);
    assert_eq!(output.all, format!("{CREATED}  cd tienda\n  nui dev\n"));
}

#[test]
fn new_no_necesita_ninguna_herramienta() {
    let world = World::new("sin-nada");
    let mut command = world.command(&world.base.join("work"), "new tienda");
    command
        .env("PATH", "/no/existe")
        .env_remove("ANDROID_HOME")
        .env_remove("ANDROID_NDK_HOME")
        .env_remove("JAVA_HOME");
    let output = world.run_command(command);
    assert_eq!(output.code, 0, "{}", output.all);
    assert_eq!(world.calls(), "", "no se ejecuta Cargo ni ADB");
}

#[test]
fn new_verbose_agrega_el_detalle() {
    let world = World::new("verbose");
    let output = world.nui(&world.base.join("work"), "new tienda --verbose");
    assert!(output.stdout.starts_with(CREATED), "{}", output.all);
    for expected in ["Carpeta: ", "Cargo.toml: ", "com.uidemo.tienda", "Motor: "] {
        assert!(
            output.stdout.contains(expected),
            "{expected}: {}",
            output.all
        );
    }
}

#[test]
fn init_y_create_punto_crean_en_la_carpeta_actual() {
    let world = World::new("init");
    for (folder, line) in [("uno", "init"), ("dos", "create .")] {
        let dir = world.base.join("work").join(folder);
        fs::create_dir_all(&dir).expect("carpeta");
        let output = world.nui(&dir, line);
        assert_eq!(output.code, 0, "{}", output.all);
        assert_eq!(output.all, format!("{CREATED}  nui dev\n"));
        assert!(dir.join("src/ui.rs").is_file());
    }
}

#[test]
fn un_nombre_invalido_no_deja_restos() {
    let world = World::new("invalido");
    let work = world.base.join("work");
    for name in ["engine", "1tienda", "ñandú", "."] {
        let output = world.nui(&work, &format!("new {name}"));
        assert_eq!(output.code, 1, "{name}: {}", output.all);
        assert!(output.all.starts_with("error: "), "{name}: {}", output.all);
    }
    assert_eq!(fs::read_dir(&work).expect("listar").count(), 0);
}

#[test]
fn sin_cargo_se_dice_como_instalarlo() {
    let world = World::new("sin-cargo");
    let app = world.app("tienda");
    for line in ["build mac", "build -mac", "run android", "clean"] {
        let mut command = world.command(&app, line);
        command.env("PATH", "/usr/bin:/bin");
        let output = world.run_command(command);
        assert_eq!(output.code, 1, "{line}: {}", output.all);
        assert!(output.all.contains("rustup.rs"), "{line}: {}", output.all);
    }
}

#[test]
fn sin_herramientas_android_se_listan_todas_antes_de_compilar() {
    let world = World::new("sin-android");
    let app = world.app("tienda");
    fs::remove_file(world.base.join("bin/cargo-ndk")).expect("quitar cargo-ndk");
    for line in ["build apk", "build", "run android", "install -android"] {
        let mut command = world.command(&app, line);
        command
            .env_remove("ANDROID_HOME")
            .env_remove("ANDROID_NDK_HOME")
            // Sin CARGO_HOME el cargo-ndk instalado en este equipo no cuenta.
            .env_remove("CARGO_HOME");
        let output = world.run_command(command);
        assert_eq!(output.code, 1, "{line}: {}", output.all);
        for expected in ["Android SDK", "Android NDK", "cargo-ndk", "nui setup"] {
            assert!(output.all.contains(expected), "{line}: {}", output.all);
        }
    }
    assert!(!world.calls().contains("cargo "), "{}", world.calls());
}

#[test]
fn run_android_no_elige_un_telefono_ni_compila() {
    let world = World::new("fisico");
    let app = world.app("tienda");
    world.devices("R58M\\tdevice product:a model:SM_A515F device:y");
    for line in ["run android", "dev android", "install android --create-key"] {
        let output = world.nui(&app, line);
        assert_eq!(output.code, 1, "{line}: {}", output.all);
        assert!(
            output.all.contains("--device R58M"),
            "{line}: {}",
            output.all
        );
    }
    let calls = world.calls();
    assert!(
        !calls.contains("cargo ") && !calls.contains("install"),
        "{calls}"
    );
}

#[test]
fn los_dispositivos_que_no_estan_listos_se_explican() {
    let world = World::new("estados");
    let app = world.app("tienda");
    for (list, expected) in [
        ("R58M\\tunauthorized usb:1", "Permitir depuración USB"),
        ("emulator-5554\\toffline", "no responde (offline)"),
        ("", "nui emu"),
    ] {
        world.devices(list);
        let output = world.nui(&app, "run android");
        assert_eq!(output.code, 1, "{}", output.all);
        assert!(output.all.contains(expected), "{list}: {}", output.all);
    }
    assert!(!world.calls().contains("cargo "), "{}", world.calls());
}

#[test]
fn con_un_solo_emulador_empieza_a_compilar() {
    let world = World::new("emulador");
    let app = world.app("tienda");
    world.devices("emulator-5554\\tdevice product:sdk model:Pixel_7 device:x");
    let output = world.nui(&app, "run android");
    // El Cargo falso siempre falla: alcanza con ver que se llegó a él.
    assert_eq!(output.code, 1, "{}", output.all);
    assert!(
        world.calls().contains("cargo ndk -t arm64-v8a"),
        "{}",
        world.calls()
    );
}

#[test]
fn release_sin_clave_no_crea_ninguna() {
    let world = World::new("clave");
    let app = world.app("tienda");
    world.devices("emulator-5554\\tdevice");
    for line in ["build aab", "build apk --release", "run android --release"] {
        let output = world.nui(&app, line);
        assert_eq!(output.code, 1, "{line}: {}", output.all);
        assert!(
            output.all.contains("--create-key"),
            "{line}: {}",
            output.all
        );
    }
    assert!(!world.base.join("home/.nui").exists());
    assert!(!world.calls().contains("cargo "), "{}", world.calls());
}

#[test]
fn una_app_movida_explica_como_repararla() {
    let world = World::new("movida");
    let app = world.app("tienda");
    let manifest = app.join("Cargo.toml");
    let text: String = fs::read_to_string(&manifest)
        .expect("Cargo.toml")
        .lines()
        .map(|line| match line.split_once(" = { path = ") {
            Some((name, _)) => format!("{name} = {{ path = \"/otra/pc/{name}\" }}\n"),
            None => format!("{line}\n"),
        })
        .collect();
    fs::write(&manifest, text).expect("romper rutas");
    for line in ["build mac", "build -mac", "run android", "build apk"] {
        let output = world.nui(&app, line);
        assert_eq!(output.code, 1, "{line}: {}", output.all);
        assert!(
            output.all.contains("/otra/pc/engine"),
            "{line}: {}",
            output.all
        );
        assert!(
            output.all.contains("nui sync engine --apply"),
            "{line}: {}",
            output.all
        );
    }
    assert_eq!(world.nui(&app, "doctor").code, 1);
    assert_eq!(world.nui(&app, "sync engine --check").code, 2);
    assert_eq!(world.nui(&app, "sync engine --apply").code, 0);
    assert_eq!(world.nui(&app, "sync engine --check").code, 0);
}

#[test]
fn fuera_de_un_proyecto_se_sugiere_crear_uno() {
    let world = World::new("fuera");
    let work = world.base.join("work");
    for line in [
        "build mac",
        "build apk",
        "run android",
        "install -android",
        "clean",
    ] {
        let output = world.nui(&work, line);
        assert_eq!(output.code, 1, "{line}: {}", output.all);
        assert!(
            output.all.contains("no hay una aplicación en"),
            "{line}: {}",
            output.all
        );
    }
}

#[test]
fn clean_sin_terminal_exige_autorizacion() {
    let world = World::new("clean");
    let app = world.base.join("work/app");
    for (path, text) in [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
        ),
        ("src/main.rs", "fn main() {}\n"),
        ("target/CACHEDIR.TAG", ""),
        ("target/debug/deps/x.o", "compilado"),
    ] {
        let path = app.join(path);
        fs::create_dir_all(path.parent().expect("carpeta")).expect("crear");
        fs::write(path, text).expect("escribir");
    }
    let object = app.join("target/debug/deps/x.o");

    let preview = world.nui(&app, "clean --dry-run");
    assert_eq!(preview.code, 0, "{}", preview.all);
    assert!(preview.all.contains("target/debug\n"), "{}", preview.all);
    let refused = world.nui(&app, "clean");
    assert_eq!(refused.code, 1, "{}", refused.all);
    assert!(refused.all.contains("--yes"), "{}", refused.all);
    assert!(object.is_file(), "todavía no se autorizó nada");

    let done = world.nui(&app, "clean --yes");
    assert_eq!(done.code, 0, "{}", done.all);
    assert!(done.all.contains("Se liberaron"), "{}", done.all);
    assert!(!object.exists() && app.join("src/main.rs").is_file());
}

#[test]
fn la_ayuda_sale_bien_y_sin_colores() {
    let world = World::new("ayuda");
    let work = world.base.join("work");
    for line in [
        "",
        "help",
        "--help",
        "dev --help",
        "help clean",
        "help all",
        "--version",
    ] {
        let output = world.nui(&work, line);
        assert_eq!(output.code, 0, "{line}: {}", output.all);
        assert!(
            !output.stdout.is_empty() && !output.all.contains('\u{1b}'),
            "{line}"
        );
    }
    assert_eq!(world.calls(), "", "la ayuda no ejecuta nada");
}

#[test]
fn doctor_acepta_una_app_solo_de_escritorio() {
    let world = World::new("escritorio");
    let app = world.app("tienda");
    fs::remove_dir_all(app.join("android")).expect("quitar android");
    let output = world.nui(&app, "doctor");
    assert_eq!(output.code, 0, "{}", output.all);
    assert!(output.all.contains("solo de escritorio"), "{}", output.all);
    let build = world.nui(&app, "build apk");
    assert!(build.all.contains("nui dev"), "{}", build.all);
}

/// Otro programa puede terminar solo a `nui`: la ventana no debe quedar abierta.
#[cfg(target_os = "macos")]
#[test]
fn run_cierra_la_app_cuando_terminan_a_nui() {
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    let world = World::new("cierre");
    let app = world.app("tienda");
    let pid_file = world.base.join("pid");
    let real = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    // «Compilar» deja un ejecutable que anota su pid y espera.
    script(
        &world.base.join("tienda"),
        &format!("echo $$ > '{}'\nexec sleep 60", pid_file.display()),
    );
    script(
        &world.base.join("bin/cargo"),
        &format!(
            "[ \"$1\" = metadata ] && exec '{real}' \"$@\"\nmkdir -p target/debug\nexec cp '{}' \
             target/debug/tienda",
            world.base.join("tienda").display()
        ),
    );
    let alive = |pid: &str| {
        let probe = Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status();
        probe.expect("kill -0").success()
    };
    for (name, number) in [("-TERM", 15), ("-INT", 2)] {
        let _ = fs::remove_file(&pid_file);
        let mut nui = world
            .command(&app, "run")
            .stdout(Stdio::null())
            .spawn()
            .expect("abrir nui");
        let limit = Instant::now() + Duration::from_secs(60);
        let pid = loop {
            match fs::read_to_string(&pid_file) {
                Ok(text) if text.ends_with('\n') => break text.trim().to_string(),
                _ => assert!(Instant::now() < limit, "la app no se abrió"),
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(alive(&pid));
        let sent = Command::new("/bin/kill")
            .args([name, &nui.id().to_string()])
            .status();
        assert!(sent.expect("enviar señal").success());
        let status = nui.wait().expect("esperar nui");
        assert!(!alive(&pid), "quedó una app huérfana con {name}");
        assert_eq!(status.signal(), Some(number), "{name}: {status}");
    }
}
