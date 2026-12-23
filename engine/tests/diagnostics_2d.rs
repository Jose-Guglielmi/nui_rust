//! Ronda de corrección 2D — A: el diagnóstico de árbol ajeno NO panica.
//!
//! El escenario corre en un SUBPROCESO para cerrar el extremo lector de
//! `stderr` antes de que el hijo escriba: un `eprintln!` con el fd 2 sin lector
//! panica, y el diagnóstico debe ignorar el error de escritura.
//!
//! El test padre re-ejecuta este mismo binario (`current_exe`) con
//! `--exact semantica_ajena` y la env var [`HIJO_ENV`]. Ejecutado en la corrida
//! normal, el hijo no ve la env var y retorna de inmediato.

use std::io::Read;
use std::process::{Command, Stdio};

use engine::semantics::{ForeignSemanticTree, SemanticInfo, SemanticRole, SemanticStore};
use engine::taffy::prelude::Style;
use engine::tree::{Paint, WidgetTree};

/// Variable de entorno que selecciona el escenario del subproceso.
const HIJO_ENV: &str = "DIAG_2D_HIJO";

/// Subcadena exacta del diagnóstico de árbol ajeno (`log_foreign_tree`).
const DIAG_AJENO: &str = "árbol ajeno: el store está asociado a";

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

/// Escenario (3): store asociado a A; operar con B es `Err` sin efectos.
#[test]
fn semantica_ajena() {
    if std::env::var_os(HIJO_ENV).as_deref() != Some(std::ffi::OsStr::new("semantica_ajena")) {
        return;
    }

    let mut a = WidgetTree::new();
    let root_a = a.create_widget(None, Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    let vivo = a.create_widget(Some(root_a), Style::default(), Paint::None);
    store.set_semantic(vivo, SemanticInfo::new(SemanticRole::Button, "A"));
    assert_eq!(store.sync_removals(&a), Ok(0), "el store se asocia a A");
    let len_antes = store.len();

    let b = WidgetTree::new();
    match store.sync_removals(&b) {
        Err(ForeignSemanticTree { store: s, tree: t }) => {
            assert_eq!(s, a.id(), "el error reporta el árbol asociado");
            assert_eq!(t, b.id(), "el error reporta el árbol recibido");
        }
        otro => panic!("sync_removals(&b) debía ser Err(ForeignSemanticTree), fue {otro:?}"),
    }
    assert!(
        matches!(store.try_retain_live(&b), Err(ForeignSemanticTree { .. })),
        "try_retain_live(&b) debía ser Err(ForeignSemanticTree)"
    );
    assert_eq!(store.retain_live(&b), 0, "retain_live(&b) no poda nada");
    assert_eq!(store.len(), len_antes, "len no cambia con árbol ajeno");

    println!("FIN_OK");
}

#[test]
fn semantica_ajena_sin_lector() {
    let (exito, stdout) = ejecutar_sin_lector("semantica_ajena", "semantica_ajena");
    assert!(exito, "el hijo debe terminar con éxito; stdout: {stdout}");
    assert!(
        stdout.contains("FIN_OK"),
        "el hijo debe llegar al final; stdout: {stdout}"
    );
}

#[test]
fn semantica_ajena_salida() {
    let salida = ejecutar_con_salida("semantica_ajena", "semantica_ajena");
    let stdout = String::from_utf8_lossy(&salida.stdout);
    let stderr = String::from_utf8_lossy(&salida.stderr);

    assert!(
        salida.status.success(),
        "stdout: {stdout} / stderr: {stderr}"
    );
    assert!(stdout.contains("FIN_OK"), "stdout: {stdout}");

    if cfg!(debug_assertions) {
        assert!(
            stderr.contains(DIAG_AJENO),
            "en debug el diagnóstico debe estar en stderr: {stderr}"
        );
    } else {
        assert!(
            !stderr.contains(DIAG_AJENO),
            "en release no debe emitirse el diagnóstico: {stderr}"
        );
    }
}
