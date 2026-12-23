//! 014-B1 — cambio de cuenta con `Scope`, sesión de tareas y restauración.
//!
//! Muestra qué hace cada pieza por separado y que el procedimiento completo
//! aísla las cuentas. Datos sintéticos; sin ventana, red ni archivos.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::executor::test_support::pool_serial_guard;
use engine::state::{
    Admission, CancelReason, Computed, ExecutorInstallError, Interrupted, PoolConfig, RejectReason,
    Resource, ResourceState, SessionHandle, StateRuntime, TaskHandle, TaskOptions, TaskOutcome,
    default_executor, install_default_executor,
};
use engine::tree::WidgetTree;
use ui::restore::{Config, RestorationRegistry};
use ui::scope::Scope;

type Clientes = Resource<String, String>;

const A: &str = "QA_ACCOUNT_A";
const B: &str = "QA_ACCOUNT_B";
const TOPE: Duration = Duration::from_secs(5);

fn sesion() -> SessionHandle {
    match install_default_executor(PoolConfig {
        workers: 2,
        queue_capacity: 16,
        legacy_threads: 4,
    }) {
        Ok(()) | Err(ExecutorInstallError::AlreadyInstalled) => {}
        Err(otro) => panic!("no se pudo instalar el pool de pruebas: {otro:?}"),
    }
    default_executor().expect("pool").open_session()
}

fn hasta(que: &str, mut condicion: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !condicion() {
        assert!(Instant::now() < limite, "no ocurrió: {que}");
        thread::yield_now();
    }
}

fn admitida(admission: Admission) -> TaskHandle {
    match admission {
        Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
        Admission::Rejected(reason) => panic!("admisión rechazada: {reason:?}"),
    }
}

fn cargar(r: &Clientes, sesion: &SessionHandle, datos: Result<&str, &str>) -> TaskHandle {
    let datos = datos.map(str::to_owned).map_err(str::to_owned);
    admitida(r.load_cancellable_in(sesion, TaskOptions::default(), |_| datos))
}

/// Carga que ignora la cancelación hasta que se suelta la compuerta.
fn cargar_lenta(
    r: &Clientes,
    sesion: &SessionHandle,
    datos: &str,
) -> (TaskHandle, mpsc::Sender<()>) {
    let (arranco, espera) = mpsc::channel();
    let (abrir, compuerta) = mpsc::channel::<()>();
    let datos = datos.to_owned();
    let h = admitida(
        r.load_cancellable_in(sesion, TaskOptions::default(), move |_| {
            let _ = arranco.send(());
            let _ = compuerta.recv();
            Ok(datos)
        }),
    );
    espera.recv_timeout(TOPE).expect("arranca");
    (h, abrir)
}

fn con_datos(datos: &str, sesion: &SessionHandle) -> Clientes {
    let r = Clientes::new();
    let h = cargar(&r, sesion, Ok(datos));
    hasta("carga", || h.is_finished());
    assert_eq!(r.snapshot(), ResourceState::Ready(datos.to_owned()));
    r
}

fn scope_vivo(tree: &WidgetTree) -> Scope {
    let scope = Scope::new();
    scope.bind(tree).expect("scope vinculado");
    scope
}

/// Desmontar cancela las tareas, pero un recurso global conserva sus datos.
#[test]
fn desmontar_el_scope_no_limpia_un_recurso_global() {
    let _serial = pool_serial_guard();
    let sesion = sesion();
    let clientes = con_datos(A, &sesion);
    let mut tree = WidgetTree::new();
    let mut scope = scope_vivo(&tree);
    let (h, abrir) = cargar_lenta(&clientes, &sesion, A);
    assert!(scope.own_task(h.clone()));

    scope.dismount(&mut tree);
    assert_eq!(
        clientes.snapshot(),
        ResourceState::Ready(A.to_owned()),
        "el desmontaje restaura lo de A: falta reset"
    );
    assert!(clientes.reset());
    assert_eq!(clientes.snapshot(), ResourceState::Idle);
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(clientes.snapshot(), ResourceState::Idle);
}

/// `reset` antes, durante y después del desmontaje: siempre queda limpio y no
/// se retiene ninguna tarea.
#[test]
fn reset_en_cualquier_momento_del_desmontaje() {
    let _serial = pool_serial_guard();
    let sesion = sesion();
    for momento in ["antes", "durante", "después"] {
        let clientes = con_datos(A, &sesion);
        let mut tree = WidgetTree::new();
        let mut scope = scope_vivo(&tree);
        let (h, abrir) = cargar_lenta(&clientes, &sesion, A);
        assert!(scope.own_task(h.clone()));
        if momento == "durante" {
            let clientes = clientes.clone();
            scope.on_cleanup(move || {
                clientes.reset();
            });
        }
        if momento == "antes" {
            clientes.reset();
        }
        scope.dismount(&mut tree);
        if momento == "después" {
            clientes.reset();
        }
        assert_eq!(clientes.snapshot(), ResourceState::Idle, "{momento}");
        assert_eq!(scope.stats().tasks, 0);
        drop(abrir);
        hasta("termina", || h.is_finished());
        assert_eq!(clientes.snapshot(), ResourceState::Idle, "{momento}");
    }
}

/// Cerrar la sesión de tareas rechaza cargas nuevas de A, pero no limpia.
#[test]
fn cerrar_la_sesion_rechaza_cargas_y_no_limpia() {
    let _serial = pool_serial_guard();
    let (de_a, de_b) = (sesion(), sesion());
    let clientes = con_datos(A, &de_a);
    let _ = de_a.close(Duration::ZERO);
    assert_eq!(clientes.snapshot(), ResourceState::Ready(A.to_owned()));
    clientes.reset();
    let tardia = clientes.load_cancellable_in(&de_a, TaskOptions::default(), |_| Ok(A.to_owned()));
    assert!(matches!(
        tardia,
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
    assert_eq!(clientes.snapshot(), ResourceState::Idle);
    let h = cargar(&clientes, &de_b, Ok(B));
    hasta("carga B", || h.is_finished());
    assert_eq!(clientes.snapshot(), ResourceState::Ready(B.to_owned()));
}

/// ASYNC-016: `change_owner` separa la restauración y nada más. Los recursos
/// los limpia la aplicación, y las dos piezas no dependen entre sí.
#[test]
fn change_owner_y_reset_son_independientes() {
    let _serial = pool_serial_guard();
    let sesion = sesion();
    let registro = RestorationRegistry::new(Config::new("qa-014b1").owner("cuenta-a"));
    let captura_de_a = registro.save_bytes().expect("captura");
    let clientes = con_datos(A, &sesion);

    registro.change_owner("cuenta-b");
    assert_eq!(
        clientes.snapshot(),
        ResourceState::Ready(A.to_owned()),
        "change_owner no toca los recursos"
    );
    clientes.reset();
    assert_eq!(clientes.snapshot(), ResourceState::Idle);
    assert!(
        registro.load_bytes(&captura_de_a).is_err(),
        "la captura de A no se carga para B"
    );
}

/// Un `Computed` guarda su propia copia hasta que se drena; después, no.
#[test]
fn un_computed_se_actualiza_con_el_drenaje_siguiente() {
    let _serial = pool_serial_guard();
    let sesion = sesion();
    let runtime = StateRuntime::new();
    let clientes = con_datos(A, &sesion);
    let fuente = clientes.clone();
    let texto = Computed::new(move || format!("{:?}", fuente.snapshot()));
    let drenar = || while runtime.drain() {};
    drenar();
    assert!(texto.get().contains(A));
    clientes.reset();
    drenar();
    assert_eq!(texto.get(), "Idle");
}

/// Los pasos en el orden recomendado, con todo lo que puede salir mal en B.
fn cerrar_sesion(
    recursos: &[&Clientes],
    sesion: &SessionHandle,
    scope: &mut Scope,
    tree: &mut WidgetTree,
    registro: &RestorationRegistry,
    nueva: &str,
) {
    let _ = sesion.close(Duration::ZERO);
    scope.dismount(tree);
    for recurso in recursos {
        recurso.reset();
    }
    registro.change_owner(nueva);
}

#[test]
fn procedimiento_completo_aisla_las_cuentas() {
    let _serial = pool_serial_guard();
    let runtime = StateRuntime::new();
    while runtime.drain() {}
    let registro = RestorationRegistry::new(Config::new("qa-014b1").owner(A));
    let (clientes, pedidos) = (Clientes::new(), Clientes::new());
    clientes.state().mark_sensitive();
    pedidos.state().mark_sensitive();
    let vistos = Arc::new(Mutex::new(Vec::<String>::new()));
    let _subs: Vec<_> = [&clientes, &pedidos]
        .map(|r| {
            let vistos = Arc::clone(&vistos);
            r.state()
                .subscribe(move |s| vistos.lock().unwrap().push(format!("{s:?}")))
        })
        .into();

    let mut tree = WidgetTree::new();
    let mut scope = scope_vivo(&tree);
    let de_a = sesion();
    let h = cargar(&clientes, &de_a, Ok(A));
    hasta("clientes de A", || h.is_finished());
    let (tardia, abrir) = cargar_lenta(&pedidos, &de_a, A);
    assert!(scope.own_task(tardia.clone()));
    while runtime.drain() {}
    assert!(vistos.lock().unwrap().iter().any(|v| v.contains(A)));

    cerrar_sesion(
        &[&clientes, &pedidos],
        &de_a,
        &mut scope,
        &mut tree,
        &registro,
        B,
    );
    vistos.lock().unwrap().clear();
    let limpio = |fase: &str| {
        while runtime.drain() {}
        for r in [&clientes, &pedidos] {
            assert!(!format!("{:?}", r.snapshot()).contains(A), "{fase}");
            assert!(!format!("{r:?}{r:#?}").contains(A), "{fase}");
        }
        let vistos = vistos.lock().unwrap();
        assert!(!vistos.iter().any(|v| v.contains(A)), "{fase}: {vistos:?}");
    };
    limpio("tras cerrar sesión");

    let de_b = sesion();
    let h = cargar(&clientes, &de_b, Err("sin red"));
    hasta("error de B", || h.is_finished());
    limpio("error de red");
    let (h, soltar) = cargar_lenta(&clientes, &de_b, B);
    assert!(clientes.cancel());
    limpio("cancelación de B");
    drop(soltar);
    hasta("termina", || h.is_finished());
    drop(abrir);
    hasta("respuesta tardía de A", || tardia.is_finished());
    assert!(matches!(
        tardia.outcome(),
        Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
            CancelReason::Shutdown | CancelReason::ScopeDismounted
        )))
    ));
    limpio("respuesta tardía de A");
    let h = admitida(
        clientes.load_cancellable_in(&de_b, TaskOptions::default(), |_| panic!("sintético")),
    );
    hasta("pánico", || h.is_finished());
    limpio("pánico de B");
    let h = cargar(&clientes, &de_b, Ok(B));
    hasta("clientes de B", || h.is_finished());
    limpio("carga de B");
    assert_eq!(clientes.snapshot(), ResourceState::Ready(B.to_owned()));
}

/// Ida y vuelta: B tampoco deja nada para A.
#[test]
fn a_b_a_no_deja_restos_en_ninguna_direccion() {
    let _serial = pool_serial_guard();
    let clientes = Clientes::new();
    for vuelta in 0..100 {
        for (cuenta, ajena) in [(A, B), (B, A)] {
            let sesion = sesion();
            let h = cargar(&clientes, &sesion, Err("sin red"));
            hasta("error", || h.is_finished());
            let antes = format!("{:?}", clientes.snapshot());
            assert!(!antes.contains(ajena), "vuelta {vuelta}: {antes}");
            let h = cargar(&clientes, &sesion, Ok(cuenta));
            hasta("carga", || h.is_finished());
            assert_eq!(clientes.value().as_deref(), Some(cuenta));
            let _ = sesion.close(Duration::ZERO);
            clientes.reset();
            assert!(clientes.start() && clientes.cancel());
            assert_eq!(clientes.snapshot(), ResourceState::Idle);
        }
    }
}
