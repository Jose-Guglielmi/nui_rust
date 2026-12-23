//! Ronda de corrección 2D — A: los diagnósticos de `Scope` NO panican.
//!
//! Los escenarios corren en un SUBPROCESO para poder cerrar el extremo lector
//! de `stderr` antes de que el hijo escriba. Un `eprintln!` con el fd 2 sin
//! lector panica; el diagnóstico debe ignorar el error de escritura.
//!
//! El test padre re-ejecuta este mismo binario (`current_exe`) con
//! `--exact <hijo>` y la env var [`HIJO_ENV`]. Ejecutado en la corrida normal,
//! el hijo no ve la env var y retorna de inmediato.

use std::io::Read;
use std::process::{Command, Stdio};

use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};
use ui::scope::Scope;

/// Variable de entorno que selecciona el escenario del subproceso.
const HIJO_ENV: &str = "DIAG_2D_HIJO";

/// Texto exacto del diagnóstico de scope abandonado (contrato 2D §8).
const DIAG_ABANDONO: &str = "Scope destruido sin desmontar";

/// Comando del subproceso: mismo binario de test, filtrado al hijo exacto.
fn comando_hijo(nombre: &str, escenario: &str) -> Command {
    let exe = std::env::current_exe().expect("current_exe del binario de test");
    let mut cmd = Command::new(exe);
    cmd.args(["--exact", nombre, "--nocapture", "--test-threads=1"])
        .env(HIJO_ENV, escenario);
    cmd
}

/// Ejecuta el hijo con `stderr` cerrado (se dropea el handle lector) y
/// devuelve `(éxito, stdout)`.
fn ejecutar_sin_lector(nombre: &str, escenario: &str) -> (bool, String) {
    let mut child = comando_hijo(nombre, escenario)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn del hijo de diagnóstico");

    // Cerrar el extremo lector de stderr ANTES de esperar: cualquier escritura
    // del hijo falla con EPIPE.
    drop(child.stderr.take());

    let mut stdout = child.stdout.take().expect("stdout pipeado");
    let status = child.wait().expect("wait del hijo");
    let mut salida = String::new();
    stdout
        .read_to_string(&mut salida)
        .expect("leer stdout del hijo");

    (status.success(), salida)
}

/// Ejecuta el hijo capturando ambos flujos con `Command::output`.
fn ejecutar_con_salida(nombre: &str, escenario: &str) -> std::process::Output {
    comando_hijo(nombre, escenario)
        .output()
        .expect("ejecutar el hijo de diagnóstico")
}

/// Escenario (1): scope vinculado, con un nodo registrado, sin `dismount`.
#[test]
fn scope_abandonado() {
    if std::env::var_os(HIJO_ENV).as_deref() != Some(std::ffi::OsStr::new("scope_abandonado")) {
        return;
    }

    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    scope
        .bind(&tree)
        .expect("vincular el scope al árbol de prueba");
    let widget = tree.create_widget(Some(root), Style::default(), Paint::None);
    let _widget = scope
        .own_in(&tree, widget)
        .expect("registrar el nodo en el scope");

    // Último clon: el Drop de `ScopeInner` corre aquí, sin `dismount`.
    drop(scope);

    println!("FIN_OK");
}

/// Escenario (2): el scope se destruye DURANTE el unwinding (sin diagnóstico).
#[test]
fn scope_unwinding() {
    if std::env::var_os(HIJO_ENV).as_deref() != Some(std::ffi::OsStr::new("scope_unwinding")) {
        return;
    }

    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        scope
            .bind(&tree)
            .expect("vincular el scope al árbol de prueba");
        let widget = tree.create_widget(Some(root), Style::default(), Paint::None);
        let _widget = scope
            .own_in(&tree, widget)
            .expect("registrar el nodo en el scope");
        scope.on_cleanup(|| {});
        panic!("x");
    }));
    assert!(resultado.is_err(), "el pánico debe ser capturado");

    println!("FIN_OK");
}

#[test]
fn scope_abandonado_sin_lector() {
    let (exito, stdout) = ejecutar_sin_lector("scope_abandonado", "scope_abandonado");
    assert!(exito, "el hijo debe terminar con éxito; stdout: {stdout}");
    assert!(
        stdout.contains("FIN_OK"),
        "el hijo debe llegar al final; stdout: {stdout}"
    );
}

#[test]
fn scope_abandonado_salida() {
    let salida = ejecutar_con_salida("scope_abandonado", "scope_abandonado");
    let stdout = String::from_utf8_lossy(&salida.stdout);
    let stderr = String::from_utf8_lossy(&salida.stderr);

    assert!(
        salida.status.success(),
        "stdout: {stdout} / stderr: {stderr}"
    );
    assert!(stdout.contains("FIN_OK"), "stdout: {stdout}");

    if cfg!(debug_assertions) {
        assert!(
            stderr.contains(DIAG_ABANDONO),
            "en debug el diagnóstico debe estar en stderr: {stderr}"
        );
    } else {
        assert!(
            !stderr.contains(DIAG_ABANDONO),
            "en release no debe emitirse el diagnóstico: {stderr}"
        );
    }
}

#[test]
fn scope_unwinding_sin_lector() {
    let (exito, stdout) = ejecutar_sin_lector("scope_unwinding", "scope_unwinding");
    assert!(exito, "el hijo debe terminar con éxito; stdout: {stdout}");
    assert!(
        stdout.contains("FIN_OK"),
        "el hijo debe llegar al final; stdout: {stdout}"
    );
}

#[test]
fn scope_unwinding_salida() {
    let salida = ejecutar_con_salida("scope_unwinding", "scope_unwinding");
    let stdout = String::from_utf8_lossy(&salida.stdout);
    let stderr = String::from_utf8_lossy(&salida.stderr);

    assert!(
        salida.status.success(),
        "stdout: {stdout} / stderr: {stderr}"
    );
    assert!(stdout.contains("FIN_OK"), "stdout: {stdout}");
    assert!(
        !stderr.contains(DIAG_ABANDONO),
        "durante el unwinding no debe emitirse el diagnóstico: {stderr}"
    );
}
