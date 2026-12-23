//! 014-B1 — `Resource::reset`, último estable capturado, escrituras externas y
//! `Debug` sensible.
//!
//! Todas las carreras se ordenan con canales, barreras o `PauseGate`; las
//! esperas con plazo son solo un tope para que un fallo no cuelgue el binario.
//! Datos sintéticos.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::state::executor::test_support::{self, PauseGate, PausePoint};
use crate::state::executor::{ExecutorHandle, PoolConfig};
use crate::state::legacy::legacy_test_guard;
use crate::state::runtime::{DrainBudget, StateRuntime};
use crate::state::task::{TaskHandle, TaskPhase};

type Texto = Resource<String, String>;

const DATOS_A: &str = "QA_ACCOUNT_A";
const DATOS_B: &str = "QA_ACCOUNT_B";
const TOPE: Duration = Duration::from_secs(5);

fn listo(texto: &str) -> ResourceState<String, String> {
    ResourceState::Ready(texto.to_owned())
}

/// Hub propio y runtime acoplado (los tests corren en paralelo).
fn aislado() -> (Arc<ReactiveHub>, StateRuntime) {
    let hub = Arc::new(ReactiveHub::new());
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    (hub, runtime)
}

fn drenar(runtime: &StateRuntime) {
    for _ in 0..32 {
        if !runtime.drain() && !runtime.has_pending() {
            return;
        }
    }
    panic!("el drenaje no se estabilizó");
}

/// Recurso con los datos de A ya publicados.
fn con_a(hub: &Arc<ReactiveHub>) -> Texto {
    let resource = Texto::new_in(Arc::clone(hub));
    assert!(resource.start() && resource.resolve(DATOS_A.to_owned()));
    resource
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

fn cancelada_explicita(handle: &TaskHandle) -> bool {
    handle.outcome()
        == Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
            CancelReason::Explicit,
        )))
}

/// Pool propio, serializado con los demás tests que crean pools. Al soltarse
/// quita las pausas y apaga los workers.
struct Banco {
    executor: ExecutorHandle,
    session: SessionHandle,
    _serial: MutexGuard<'static, ()>,
}

impl Banco {
    fn nuevo(workers: usize) -> Self {
        let serial = test_support::pool_serial_guard();
        test_support::clear();
        // El presupuesto de workers es de proceso y lo fija el primer pool: sin
        // esto, un pool de 1 creado por otra prueba impide crear uno de 2.
        executor::reset_default_executor_for_tests();
        let executor = executor::test_executor(PoolConfig {
            workers,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        Self {
            executor,
            session,
            _serial: serial,
        }
    }

    fn cargar(
        &self,
        resource: &Texto,
        task: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> TaskHandle {
        admitida(resource.load_cancellable_in(&self.session, TaskOptions::default(), task))
    }

    /// Tarea que ignora la cancelación: avisa que arrancó y retorna cuando se
    /// abre (o se suelta) la compuerta.
    fn cargar_bloqueada(
        &self,
        resource: &Texto,
        resultado: Result<String, String>,
    ) -> (TaskHandle, mpsc::Sender<()>) {
        let (arranco, espera) = mpsc::channel();
        let (abrir, compuerta) = mpsc::channel();
        let handle = self.cargar(resource, move |_| {
            let _ = arranco.send(());
            let _ = compuerta.recv();
            resultado
        });
        espera.recv_timeout(TOPE).expect("la tarea arranca");
        (handle, abrir)
    }

    fn pausar(&self, punto: PausePoint) -> Arc<PauseGate> {
        let gate = PauseGate::new();
        test_support::install(punto, Arc::clone(&gate));
        gate
    }

    /// No quedan reservas, cola ni ejecuciones.
    fn exigir_vacio(&self) {
        hasta("el pool queda vacío", || {
            let c = self.executor.counters();
            c.queued == 0 && c.enqueued == 0 && c.executing == 0
        });
    }
}

impl Drop for Banco {
    fn drop(&mut self) {
        test_support::clear();
        let _ = self.executor.shutdown(TOPE);
    }
}

/// Valor que cuenta instancias vivas y clones.
struct Contado {
    vivos: Arc<AtomicUsize>,
    clones: Arc<AtomicUsize>,
}

impl Contado {
    fn nuevo(vivos: &Arc<AtomicUsize>, clones: &Arc<AtomicUsize>) -> Self {
        vivos.fetch_add(1, Ordering::SeqCst);
        Self {
            vivos: Arc::clone(vivos),
            clones: Arc::clone(clones),
        }
    }
}

impl Clone for Contado {
    fn clone(&self) -> Self {
        self.clones.fetch_add(1, Ordering::SeqCst);
        Self::nuevo(&self.vivos, &self.clones)
    }
}

impl PartialEq for Contado {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

impl Drop for Contado {
    fn drop(&mut self) {
        self.vivos.fetch_sub(1, Ordering::SeqCst);
    }
}

// ───────────────────────── reset básico ─────────────────────────

#[test]
fn reset_desde_ready_deja_idle_sin_valor() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    assert!(r.reset());
    assert_eq!(r.snapshot(), ResourceState::Idle);
    assert_eq!(r.value(), None);
}

#[test]
fn reset_desde_failed_descarta_el_error() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    assert!(r.start() && r.fail(DATOS_A.to_owned()));
    assert!(r.reset());
    assert_eq!(r.snapshot(), ResourceState::Idle);
    assert!(r.start() && r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Idle, "el error tampoco vuelve");
}

#[test]
fn reset_en_idle_no_notifica_y_devuelve_false() {
    let (hub, rt) = aislado();
    let r = Texto::new_in(hub);
    let version = r.state().version();
    assert!(!r.reset());
    assert_eq!(r.state().version(), version);
    assert!(!rt.has_pending(), "no encola nada");
}

#[test]
fn reset_repetido_es_seguro_y_silencioso() {
    let (hub, rt) = aislado();
    let r = con_a(&hub);
    assert!(r.reset());
    let version = r.state().version();
    for _ in 0..10 {
        assert!(!r.reset());
    }
    assert_eq!(r.state().version(), version);
    drenar(&rt);
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn reset_notifica_idle_una_sola_vez() {
    let (hub, rt) = aislado();
    let r = con_a(&hub);
    drenar(&rt);
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let destino = Arc::clone(&vistos);
    let _sub = r
        .state()
        .subscribe(move |s| destino.lock().unwrap().push(s.clone()));
    r.reset();
    r.reset();
    drenar(&rt);
    assert_eq!(*vistos.lock().unwrap(), vec![ResourceState::Idle]);
}

#[test]
fn reset_alcanza_a_todos_los_clones() {
    let (hub, _rt) = aislado();
    let original = con_a(&hub);
    let clon = original.clone();
    let senal = original.state().clone();
    assert!(clon.reset());
    assert_eq!(original.snapshot(), ResourceState::Idle);
    assert_eq!(senal.get(), ResourceState::Idle);
    assert!(original.start() && original.cancel());
    assert_eq!(clon.snapshot(), ResourceState::Idle);
}

#[test]
fn reset_permite_operaciones_nuevas() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.reset();
    assert!(r.start() && r.resolve(DATOS_B.to_owned()));
    assert_eq!(r.snapshot(), listo(DATOS_B));
    assert!(r.reset());
    let vuelo = r.start_flight().expect("abre vuelo");
    assert!(vuelo.fail("error de B".to_owned()));
    assert_eq!(r.snapshot(), ResourceState::Failed("error de B".to_owned()));
}

#[test]
fn reset_no_clona_ni_compara_el_valor() {
    /// `Clone` y `PartialEq` prohibidos una vez publicado el valor.
    struct Intocable(Arc<AtomicBool>);
    impl Clone for Intocable {
        fn clone(&self) -> Self {
            assert!(!self.0.load(Ordering::SeqCst), "clonó el valor");
            Self(Arc::clone(&self.0))
        }
    }
    impl PartialEq for Intocable {
        fn eq(&self, _: &Self) -> bool {
            assert!(!self.0.load(Ordering::SeqCst), "comparó el valor");
            false
        }
    }
    let (hub, rt) = aislado();
    let prohibido = Arc::new(AtomicBool::new(true));
    let r = Resource::<Intocable, String>::new_in(hub);
    assert!(r.start() && r.resolve(Intocable(Arc::clone(&prohibido))));
    // Tampoco lo hacen las transiciones habituales.
    assert!(r.start() && r.cancel());
    assert!(r.reset());
    drenar(&rt);
    assert_eq!(Arc::strong_count(&prohibido), 1, "el valor se destruyó");
}

#[test]
fn reset_libera_un_tipo_no_clonable_dentro_de_un_arc() {
    struct NoClonable;
    #[derive(Clone)]
    struct Compartido(Arc<NoClonable>);
    impl PartialEq for Compartido {
        fn eq(&self, otro: &Self) -> bool {
            Arc::ptr_eq(&self.0, &otro.0)
        }
    }
    let (hub, rt) = aislado();
    let valor = Arc::new(NoClonable);
    let r = Resource::<Compartido, String>::new_in(hub);
    assert!(r.start() && r.resolve(Compartido(Arc::clone(&valor))));
    r.reset();
    drenar(&rt);
    assert_eq!(Arc::strong_count(&valor), 1);
}

#[test]
fn reset_no_crea_el_ejecutor_ni_hilos() {
    let _serial = test_support::pool_serial_guard();
    executor::reset_default_executor_for_tests();
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.reset();
    assert!(!executor::default_executor_started_for_tests());
    assert_eq!(executor::live_process_workers_for_tests(), 0);
}

// ───────────────────────── cancelación y último estable ─────────────────────────

#[test]
fn cancel_restaura_el_valor_dentro_de_la_misma_cuenta() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    for _ in 0..3 {
        assert!(r.start() && r.cancel());
        assert_eq!(r.snapshot(), listo(DATOS_A));
    }
    assert!(!r.cancel(), "sin carga no hay nada que cancelar");
    assert_eq!(r.snapshot(), listo(DATOS_A));
}

#[test]
fn cancel_restaura_el_error_dentro_de_la_misma_cuenta() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    assert!(r.start() && r.fail("sin red".to_owned()));
    assert!(r.start() && r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Failed("sin red".to_owned()));
}

#[test]
fn cancel_de_una_supersesion_vuelve_al_estable_original() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    // Un vuelo manual abre `Loading`; la tarea lo supersede sin pasar por un
    // estado estable (D-B-13).
    let viejo = r.start_flight().expect("abre vuelo");
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_B.to_owned()));
    assert!(r.cancel());
    assert_eq!(r.snapshot(), listo(DATOS_A));
    assert!(!viejo.resolve("tarde".to_owned()));
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_A));
}

#[test]
fn e49_cancelacion_despues_de_reset_no_recupera_a() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.reset();
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_B.to_owned()));
    assert!(r.is_loading());
    assert!(r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Idle);
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn e49_panico_despues_de_reset_no_recupera_a() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    // Dentro de la misma cuenta, el pánico restaura (D-B-3).
    let h = banco.cargar(&r, |_| panic!("pánico sintético"));
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_A));
    r.reset();
    let h = banco.cargar(&r, |_| panic!("pánico sintético"));
    hasta("termina", || h.is_finished());
    assert!(matches!(h.outcome(), Some(TaskOutcome::Panicked(_))));
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn e49_plazo_despues_de_reset_no_recupera_a() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.reset();
    let plazo = TaskOptions {
        deadline: Some(Duration::from_millis(1)),
    };
    let h = admitida(r.load_cancellable_in(&banco.session, plazo, |token| {
        while token.check().is_ok() {
            thread::yield_now();
        }
        Ok(DATOS_B.to_owned())
    }));
    hasta("termina", || h.is_finished());
    assert_eq!(
        h.outcome(),
        Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded))
    );
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn error_despues_de_reset_solo_conserva_el_error_de_b() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.reset();
    let h = banco.cargar(&r, |_| Err("error de B".to_owned()));
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), ResourceState::Failed("error de B".to_owned()));
    assert!(r.start() && r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Failed("error de B".to_owned()));
}

// ───────────────────────── concurrencia y respuestas tardías ─────────────────────────

#[test]
fn reset_retira_una_tarea_en_cola_sin_ejecutarla() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let otro = Texto::new_in(Arc::clone(&hub));
    let (ocupa, abrir) = banco.cargar_bloqueada(&otro, Ok(String::new()));
    let r = con_a(&hub);
    let corrio = Arc::new(AtomicBool::new(false));
    let marca = Arc::clone(&corrio);
    let h = banco.cargar(&r, move |_| {
        marca.store(true, Ordering::SeqCst);
        Ok(DATOS_A.to_owned())
    });
    assert_eq!(h.phase(), TaskPhase::Queued);
    assert!(r.reset());
    assert!(h.is_finished() && cancelada_explicita(&h));
    assert_eq!(r.snapshot(), ResourceState::Idle);
    // El slot quedó libre: la carga nueva entra como activa.
    let nueva = banco.cargar(&r, |_| Ok(DATOS_B.to_owned()));
    assert!(r.is_loading());
    drop(abrir);
    hasta("terminan", || ocupa.is_finished() && nueva.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_B));
    assert!(!corrio.load(Ordering::SeqCst));
    banco.exigir_vacio();
}

#[test]
fn reset_avisa_por_el_token_a_la_tarea_en_curso() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let (arranco, espera) = mpsc::channel();
    let h = banco.cargar(&r, move |token| {
        let _ = arranco.send(());
        while token.check().is_ok() {
            thread::yield_now();
        }
        Ok(DATOS_A.to_owned())
    });
    espera.recv_timeout(TOPE).expect("arranca");
    assert!(r.reset());
    hasta("la tarea ve la cancelación", || h.is_finished());
    assert!(cancelada_explicita(&h));
    assert_eq!(r.snapshot(), ResourceState::Idle);
    banco.exigir_vacio();
}

#[test]
fn reset_no_espera_a_una_tarea_que_ignora_la_cancelacion() {
    let banco = Banco::nuevo(2);
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let (vieja, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_A.to_owned()));
    assert!(r.reset(), "retorna con la tarea todavía bloqueada");
    assert_eq!(vieja.phase(), TaskPhase::Running);
    assert_eq!(r.snapshot(), ResourceState::Idle);

    // Contrato R03-B §3.1: la vieja conserva el slot hasta retornar.
    assert!(!r.start());
    assert!(r.start_flight().is_none());
    let nueva = banco.cargar(&r, |_| Ok(DATOS_B.to_owned()));
    assert_eq!(nueva.phase(), TaskPhase::Queued);
    assert_eq!(r.snapshot(), ResourceState::Idle, "no queda en Loading");

    abrir.send(()).unwrap();
    hasta("terminan", || vieja.is_finished() && nueva.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_B));
    banco.exigir_vacio();
}

#[test]
fn reset_retira_tambien_la_pendiente() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let (activa, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_A.to_owned()));
    let pendiente = banco.cargar(&r, |_| Ok(DATOS_A.to_owned()));
    assert!(r.reset());
    assert!(pendiente.is_finished() && cancelada_explicita(&pendiente));
    assert!(cancelada_explicita(&activa) && !activa.is_finished());
    drop(abrir);
    hasta("termina la activa", || activa.is_finished());
    banco.exigir_vacio();
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

/// La publicación ya empezó (pasó su primer control) cuando llega el reset.
fn publicacion_pausada(resultado: Result<String, String>) {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let gate = banco.pausar(PausePoint::PublishAfterLatchCheck);
    let h = banco.cargar(&r, move |_| resultado);
    gate.wait_reached();
    assert!(r.reset());
    test_support::clear();
    gate.release();
    hasta("termina", || h.is_finished());
    assert!(cancelada_explicita(&h));
    assert_eq!(r.snapshot(), ResourceState::Idle);
    banco.exigir_vacio();
}

#[test]
fn publicacion_de_valor_en_marcha_se_descarta() {
    publicacion_pausada(Ok(DATOS_A.to_owned()));
}

#[test]
fn publicacion_de_error_en_marcha_se_descarta() {
    publicacion_pausada(Err(DATOS_A.to_owned()));
}

#[test]
fn panico_de_a_despues_de_reset_no_toca_lo_de_b() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let _legacy = legacy_test_guard();
    let r = con_a(&hub);
    let (arranco, espera) = mpsc::channel();
    let (abrir, compuerta) = mpsc::channel::<()>();
    let h = banco.cargar(&r, move |_| {
        let _ = arranco.send(());
        let _ = compuerta.recv();
        panic!("pánico sintético de A")
    });
    espera.recv_timeout(TOPE).expect("arranca");
    r.reset();
    // B carga por la vía que no espera al ejecutor.
    assert!(r.load_with(|| Ok(DATOS_B.to_owned())));
    hasta("B publica", || !r.is_loading());
    drop(abrir);
    hasta("termina A", || h.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_B));
}

#[test]
fn plazo_de_a_vencido_despues_de_reset_no_restaura() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let (arranco, espera) = mpsc::channel();
    let (abrir, compuerta) = mpsc::channel::<()>();
    let plazo = TaskOptions {
        deadline: Some(Duration::from_millis(200)),
    };
    let h = admitida(r.load_cancellable_in(&banco.session, plazo, move |token| {
        let _ = arranco.send(());
        let _ = compuerta.recv();
        // Retorna siempre vencida.
        let limite = token.deadline().expect("tiene plazo");
        while Instant::now() < limite {
            thread::yield_now();
        }
        Ok(DATOS_A.to_owned())
    }));
    espera.recv_timeout(TOPE).expect("arranca");
    r.reset();
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn reset_entre_la_admision_y_el_encolado_no_deja_carga_colgada() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let gate = banco.pausar(PausePoint::AfterRegister);
    let cargador = {
        let (r, session) = (r.clone(), banco.session.clone());
        thread::spawn(move || {
            r.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(DATOS_A.to_owned()))
        })
    };
    gate.wait_reached();
    assert!(r.reset());
    test_support::clear();
    gate.release();
    let admision = cargador.join().unwrap();
    assert!(
        matches!(admision, Admission::Rejected(_)),
        "el rechazo es observable: {admision:?}"
    );
    assert_eq!(r.snapshot(), ResourceState::Idle);
    banco.exigir_vacio();
}

#[test]
fn carga_admitida_despues_de_reset_es_una_operacion_nueva() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    // La llamada empezó antes, pero todavía no fue admitida por el recurso.
    let gate = banco.pausar(PausePoint::AfterReserve);
    let cargador = {
        let (r, session) = (r.clone(), banco.session.clone());
        thread::spawn(move || {
            r.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(DATOS_B.to_owned()))
        })
    };
    gate.wait_reached();
    r.reset();
    test_support::clear();
    gate.release();
    let h = admitida(cargador.join().unwrap());
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_B));
}

#[test]
fn hilo_de_load_with_que_retorna_tarde_se_descarta() {
    let _legacy = legacy_test_guard();
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let (abrir, compuerta) = mpsc::channel::<()>();
    let (termino, fin) = mpsc::channel();
    // El aviso viaja en el valor: se envía al destruirlo, ya rechazado.
    struct Aviso(mpsc::Sender<()>);
    impl Drop for Aviso {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let aviso = Aviso(termino);
    assert!(r.load_with(move || {
        let _aviso = aviso;
        let _ = compuerta.recv();
        Ok(DATOS_A.to_owned())
    }));
    assert!(r.reset());
    assert!(
        r.start(),
        "B abre su carga manual sin esperar al hilo viejo"
    );
    drop(abrir);
    fin.recv_timeout(TOPE).expect("el hilo viejo retorna");
    hasta("el vuelo viejo se da de baja", || {
        r.core.legacy_flights.load(Ordering::SeqCst) == 0
    });
    assert!(r.is_loading(), "la carga de B sigue intacta");
    assert!(r.resolve(DATOS_B.to_owned()));
    assert_eq!(r.snapshot(), listo(DATOS_B));
}

#[test]
fn reset_antes_de_crear_el_hilo_de_load_with() {
    let _legacy = legacy_test_guard();
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let (abierto, espera) = mpsc::channel();
    let (seguir, pausa) = mpsc::channel::<()>();
    let pausa = Mutex::new(pausa);
    r.set_test_legacy_before_spawn_hook(Arc::new(move || {
        let _ = abierto.send(());
        let _ = pausa.lock().unwrap().recv();
    }));
    let cargador = {
        let r = r.clone();
        thread::spawn(move || r.load_with(|| Ok(DATOS_A.to_owned())))
    };
    espera.recv_timeout(TOPE).expect("el vuelo se abrió");
    assert!(r.is_loading());
    assert!(r.reset());
    drop(seguir);
    let _ = cargador.join().unwrap();
    hasta("el hilo termina", || {
        r.core.legacy_flights.load(Ordering::SeqCst) == 0
    });
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn manual_flight_antiguo_no_publica_ni_sobre_un_vuelo_nuevo() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let viejo = r.start_flight().expect("abre vuelo");
    r.reset();
    let nuevo = r.start_flight().expect("B abre el suyo enseguida");
    assert!(!viejo.resolve(DATOS_A.to_owned()));
    assert!(r.is_loading());
    assert!(nuevo.resolve(DATOS_B.to_owned()));
    assert_eq!(r.snapshot(), listo(DATOS_B));
}

/// Límite real de la API histórica (D-B-12): `resolve` no dice de qué
/// operación viene. Sin otra carga abierta se rechaza; con una carga manual
/// abierta, publica en ella.
#[test]
fn resolve_sin_identidad_conserva_su_limite_documentado() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    assert!(r.start());
    r.reset();
    assert!(
        !r.resolve(DATOS_A.to_owned()),
        "sin carga abierta no publica"
    );
    assert!(!r.fail(DATOS_A.to_owned()));
    assert_eq!(r.snapshot(), ResourceState::Idle);

    assert!(r.start(), "carga manual de B");
    assert!(
        r.resolve(DATOS_A.to_owned()),
        "un resolve viejo es indistinguible del de B"
    );
}

#[test]
fn resets_simultaneos_dejan_un_solo_cambio() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let version = r.state().version();
    let barrera = Arc::new(Barrier::new(8));
    let hilos: Vec<_> = (0..8)
        .map(|_| {
            let (r, barrera) = (r.clone(), Arc::clone(&barrera));
            thread::spawn(move || {
                barrera.wait();
                r.reset()
            })
        })
        .collect();
    let aplicados = hilos
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|aplico| *aplico)
        .count();
    assert_eq!(aplicados, 1);
    assert_eq!(r.state().version(), version + 1);
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

/// Publicación y reset arrancan juntos. Gane quien gane, cuando reset retornó
/// nadie vuelve a ver el dato, ni leyendo ni cancelando.
#[test]
fn publicacion_que_compite_con_reset() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    for _ in 0..500 {
        let vuelo = r.start_flight().expect("abre vuelo");
        let barrera = Barrier::new(2);
        thread::scope(|s| {
            s.spawn(|| {
                barrera.wait();
                let _ = vuelo.resolve(DATOS_A.to_owned());
            });
            barrera.wait();
            r.reset();
            assert_eq!(r.snapshot(), ResourceState::Idle);
        });
        assert_eq!(r.snapshot(), ResourceState::Idle);
        assert!(r.start() && r.cancel());
        assert_eq!(r.snapshot(), ResourceState::Idle);
    }
}

#[test]
fn reset_desde_un_callback_de_la_misma_senal() {
    let (hub, rt) = aislado();
    let r = Texto::new_in(hub);
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let (otro, destino) = (r.clone(), Arc::clone(&vistos));
    let _sub = r.state().subscribe(move |s| {
        destino.lock().unwrap().push(s.clone());
        if matches!(s, ResourceState::Ready(_)) {
            assert!(otro.reset());
        }
    });
    assert!(r.start() && r.resolve(DATOS_A.to_owned()));
    drenar(&rt);
    assert_eq!(
        *vistos.lock().unwrap(),
        vec![listo(DATOS_A), ResourceState::Idle]
    );
}

#[test]
fn reset_desde_la_propia_tarea() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let interno = r.clone();
    let h = banco.cargar(&r, move |token| {
        assert!(interno.reset());
        assert!(token.is_cancelled());
        Ok(DATOS_A.to_owned())
    });
    hasta("termina", || h.is_finished());
    assert!(cancelada_explicita(&h));
    assert_eq!(r.snapshot(), ResourceState::Idle);
    banco.exigir_vacio();
}

#[test]
fn reset_dentro_de_un_reductor_se_rechaza_como_toda_escritura() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let otra = Signal::new_in(0_u32, hub);
    let resultado = panic::catch_unwind(AssertUnwindSafe(|| {
        otra.update(|_| {
            r.reset();
        })
    }));
    assert!(resultado.is_err());
    // El rechazo ocurre antes de tocar nada y no deja locks tomados.
    assert_eq!(r.snapshot(), listo(DATOS_A));
    assert!(r.reset());
}

// ───────────────────────── entregas a suscriptores ─────────────────────────

/// Un drenaje con presupuesto deja una entrega a medias; el reset llega entre
/// dos cuadros. El suscriptor que faltaba no recibe el dato viejo.
#[test]
fn entrega_a_medias_no_llega_despues_de_reset() {
    for con_reset in [false, true] {
        let (hub, rt) = aislado();
        rt.set_drain_budget(DrainBudget {
            max_invocations: Some(1),
            max_duration: None,
        });
        let r = con_a(&hub);
        let _primero = r.state().subscribe(|_| {});
        let vistos = Arc::new(Mutex::new(Vec::new()));
        let destino = Arc::clone(&vistos);
        let _segundo = r
            .state()
            .subscribe(move |s| destino.lock().unwrap().push(s.clone()));
        rt.drain();
        assert!(rt.has_pending(), "queda el segundo suscriptor");
        if con_reset {
            r.reset();
        } else {
            // Sin reset la entrega a medias sigue completándose como siempre.
            r.state().set(ResourceState::Idle);
        }
        drenar(&rt);
        let esperado = if con_reset {
            vec![ResourceState::Idle]
        } else {
            vec![listo(DATOS_A), ResourceState::Idle]
        };
        assert_eq!(*vistos.lock().unwrap(), esperado, "reset = {con_reset}");
    }
}

/// El lote ya extraído contiene el dato viejo cuando otro callback hace reset.
#[test]
fn lote_ya_extraido_no_entrega_el_dato_viejo() {
    let (hub, rt) = aislado();
    let cerrar = Signal::new_in(false, Arc::clone(&hub));
    let r = Texto::new_in(hub);
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let destino = Arc::clone(&vistos);
    let _s1 = r
        .state()
        .subscribe(move |s| destino.lock().unwrap().push(s.clone()));
    let otro = r.clone();
    let _s2 = cerrar.subscribe(move |_| {
        otro.reset();
    });
    // `cerrar` se entrega primero (FIFO) y las dos van en el mismo lote.
    cerrar.set(true);
    assert!(r.start() && r.resolve(DATOS_A.to_owned()));
    drenar(&rt);
    assert_eq!(*vistos.lock().unwrap(), vec![ResourceState::Idle]);
}

// ───────────────────────── escrituras externas ─────────────────────────

#[test]
fn e50_idle_directo_ya_no_recupera_al_cancelar() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.state().set(ResourceState::Idle);
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_B.to_owned()));
    assert!(r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Idle);
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn escritura_directa_durante_la_carga_anula_lo_guardado() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    assert!(r.start(), "guarda los datos de A");
    r.state().set(ResourceState::Idle);
    r.state().set(ResourceState::Loading);
    assert!(r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

#[test]
fn escritura_directa_de_un_valor_es_lo_que_se_restaura() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.state().set(listo(DATOS_B));
    assert!(r.start() && r.cancel());
    assert_eq!(r.snapshot(), listo(DATOS_B));
}

#[test]
fn resultado_viejo_no_publica_sobre_un_loading_escrito_a_mano() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let viejo = r.start_flight().expect("abre vuelo");
    r.state().set(ResourceState::Idle);
    r.state().set(ResourceState::Loading);
    assert!(!viejo.resolve(DATOS_A.to_owned()));
    // La vía histórica sigue sirviendo a quien escribió ese `Loading`.
    assert!(r.resolve(DATOS_B.to_owned()));
    assert_eq!(r.snapshot(), listo(DATOS_B));
}

/// `reset` abre época aunque nadie abra otro vuelo: al retornar, la tarea vieja
/// no confunde con el suyo un `Loading` que la app escribió a mano.
#[test]
fn una_tarea_vieja_no_toca_un_loading_escrito_despues_de_reset() {
    for resultado in [Ok(DATOS_A.to_owned()), Err(DATOS_A.to_owned())] {
        let banco = Banco::nuevo(1);
        let (hub, _rt) = aislado();
        let r = Texto::new_in(hub);
        let (h, abrir) = banco.cargar_bloqueada(&r, resultado);
        r.reset();
        r.state().set(ResourceState::Loading);
        drop(abrir);
        hasta("termina", || h.is_finished());
        banco.exigir_vacio();
        hasta("el slot queda libre", || {
            !r.core.with_state(|_, s| s.is_exec())
        });
        assert!(r.is_loading(), "la carga manual de B sigue abierta");
        assert!(r.resolve(DATOS_B.to_owned()));
        assert_eq!(r.snapshot(), listo(DATOS_B));
    }
}

/// Una tarea admitida sobre un `Loading` escrito a mano lo adopta: publica con
/// normalidad y, si se cancela, no revive lo que había antes.
#[test]
fn carga_sobre_un_loading_escrito_a_mano_funciona() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.state().set(ResourceState::Loading);
    let version = r.state().version();
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_B.to_owned()));
    assert_eq!(r.state().version(), version, "adoptarlo no notifica");
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), listo(DATOS_B));

    r.state().set(ResourceState::Loading);
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_A.to_owned()));
    assert!(r.cancel());
    assert_eq!(r.snapshot(), ResourceState::Idle);
    drop(abrir);
    hasta("termina", || h.is_finished());
}

/// Por qué la escritura directa no reemplaza a `reset`: no cancela nada.
#[test]
fn escritura_directa_no_cancela_la_tarea() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_A.to_owned()));
    r.state().set(ResourceState::Idle);
    assert_eq!(h.outcome(), None, "sigue trabajando sin enterarse");
    assert!(r.reset(), "reset sí la alcanza");
    assert!(cancelada_explicita(&h));
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), ResourceState::Idle);
}

// ───────────────────────── Debug sensible ─────────────────────────

fn formatos(r: &Texto) -> String {
    format!("{r:?}\n{r:#?}\n{:?}\n{:#?}", r.state(), r.state())
}

#[test]
fn debug_de_un_recurso_normal_muestra_el_estado() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    assert_eq!(
        format!("{r:?}"),
        format!("Resource {{ state: Ready(\"{DATOS_A}\") }}")
    );
}

#[test]
fn debug_sensible_no_filtra_en_ningun_estado() {
    let (hub, _rt) = aislado();
    let r = Texto::new_in(hub);
    r.state().clone().mark_sensitive();
    let exigir = |fase: &str| {
        let salida = formatos(&r) + &formatos(&r.clone());
        assert!(!salida.contains(DATOS_A), "{fase}: {salida}");
        assert!(
            format!("{r:?}") == "Resource { state: <sensible> }",
            "{fase}: {r:?}"
        );
    };
    exigir("Idle");
    assert!(r.start());
    exigir("Loading");
    assert!(r.resolve(DATOS_A.to_owned()));
    exigir("Ready");
    assert!(r.start());
    exigir("Loading con último estable");
    assert!(r.cancel());
    exigir("cancelado");
    assert!(r.start() && r.fail(format!("cuenta {DATOS_A}")));
    exigir("Failed");
    r.reset();
    exigir("tras reset");
}

#[test]
fn debug_respeta_una_marca_puesta_despues_de_cargar() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let clon = r.clone();
    assert!(formatos(&r).contains(DATOS_A));
    clon.state().mark_sensitive();
    assert!(!formatos(&r).contains(DATOS_A));
}

#[test]
fn debug_sensible_no_invoca_el_debug_del_valor() {
    #[derive(Clone, PartialEq)]
    struct Explota;
    impl fmt::Debug for Explota {
        fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
            panic!("se formateó un valor protegido")
        }
    }
    let (hub, _rt) = aislado();
    let r = Resource::<Explota, Explota>::new_in(hub);
    r.state().mark_sensitive();
    assert!(r.start() && r.resolve(Explota));
    assert_eq!(format!("{r:?}"), "Resource { state: <sensible> }");
    assert!(r.start() && r.fail(Explota));
    assert_eq!(format!("{r:#?}"), "Resource {\n    state: <sensible>,\n}");
}

#[test]
fn la_marca_sensible_sobrevive_a_reset() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.state().mark_sensitive();
    r.reset();
    assert!(r.state().is_sensitive());
    assert!(r.start() && r.resolve(DATOS_B.to_owned()));
    assert!(!formatos(&r).contains(DATOS_B));
}

/// Límite documentado: una copia deja de estar bajo la marca.
#[test]
fn una_copia_del_estado_no_queda_protegida() {
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    r.state().mark_sensitive();
    assert!(format!("{:?}", r.snapshot()).contains(DATOS_A));
}

// ───────────────────────── memoria ─────────────────────────

fn contadores() -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
    (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)))
}

#[test]
fn ready_retiene_una_sola_copia_y_ninguna_transicion_clona() {
    let (hub, rt) = aislado();
    let (vivos, clones) = contadores();
    let r = Resource::<Contado, String>::new_in(hub);
    assert!(r.start() && r.resolve(Contado::nuevo(&vivos, &clones)));
    drenar(&rt);
    assert_eq!(vivos.load(Ordering::SeqCst), 1);
    assert!(r.start(), "el estable es el mismo valor, no otro");
    assert_eq!(vivos.load(Ordering::SeqCst), 1);
    assert!(r.cancel() && r.start());
    assert!(r.resolve(Contado::nuevo(&vivos, &clones)));
    drenar(&rt);
    assert_eq!(
        vivos.load(Ordering::SeqCst),
        1,
        "publicar soltó el anterior"
    );
    assert_eq!(clones.load(Ordering::SeqCst), 0);
}

#[test]
fn reset_suelta_el_valor_visible_y_el_ultimo_estable() {
    for cargando in [false, true] {
        let (hub, rt) = aislado();
        let (vivos, clones) = contadores();
        let r = Resource::<Contado, String>::new_in(hub);
        assert!(r.start() && r.resolve(Contado::nuevo(&vivos, &clones)));
        if cargando {
            assert!(r.start());
        }
        assert!(r.reset());
        assert!(r.core.last_stable.lock().unwrap().is_none());
        drenar(&rt);
        assert_eq!(vivos.load(Ordering::SeqCst), 0, "cargando = {cargando}");
        assert_eq!(clones.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn mil_ciclos_con_reset_no_acumulan_valores() {
    let (hub, rt) = aislado();
    let (vivos, clones) = contadores();
    let r = Resource::<Contado, String>::new_in(hub);
    for n in 0..1000 {
        assert!(r.start() && r.resolve(Contado::nuevo(&vivos, &clones)));
        if n % 2 == 0 {
            assert!(r.start());
        }
        assert!(r.reset());
        assert!(vivos.load(Ordering::SeqCst) <= 1);
    }
    drenar(&rt);
    assert_eq!(vivos.load(Ordering::SeqCst), 0);
    assert_eq!(clones.load(Ordering::SeqCst), 0);
}

#[test]
fn reset_no_crea_ciclos_ni_retiene_el_nucleo() {
    let banco = Banco::nuevo(1);
    let (hub, _rt) = aislado();
    let r = con_a(&hub);
    let nucleo: Weak<_> = Arc::downgrade(&r.core);
    let (h, abrir) = banco.cargar_bloqueada(&r, Ok(DATOS_A.to_owned()));
    r.reset();
    drop(r);
    // Mientras corre, la retiene la tarea; al retornar no queda nadie.
    assert!(nucleo.upgrade().is_some());
    drop(abrir);
    hasta("termina", || h.is_finished());
    hasta("el núcleo se libera", || nucleo.upgrade().is_none());
}

/// Contrato R03-B §7.1, regla 2: los destructores del usuario corren fuera de
/// los locks. Este escribe una señal, lo que dentro de un reductor es pánico.
#[test]
fn los_valores_descartados_se_destruyen_fuera_del_lock() {
    #[derive(Clone)]
    struct Avisa(Signal<u32>);
    impl PartialEq for Avisa {
        fn eq(&self, _: &Self) -> bool {
            false
        }
    }
    impl Drop for Avisa {
        fn drop(&mut self) {
            let n = self.0.get();
            self.0.set(n + 1);
        }
    }
    let (hub, rt) = aislado();
    let caidas = Signal::new_in(0_u32, Arc::clone(&hub));
    let r = Resource::<Avisa, String>::new_in(hub);
    // Resultado rechazado.
    let vuelo = r.start_flight().expect("abre vuelo");
    r.reset();
    assert!(!vuelo.resolve(Avisa(caidas.clone())));
    assert_eq!(caidas.get(), 1);
    assert!(!r.resolve(Avisa(caidas.clone())));
    assert_eq!(caidas.get(), 2);
    // Último estable retirado al publicar otro resultado.
    assert!(r.start() && r.resolve(Avisa(caidas.clone())));
    drenar(&rt);
    assert!(r.start() && r.fail("e".to_owned()));
    drenar(&rt);
    assert_eq!(caidas.get(), 3);
    // Valor visible y último estable retirados por `reset`.
    assert!(r.start() && r.resolve(Avisa(caidas.clone())));
    drenar(&rt);
    assert!(r.reset());
    assert_eq!(caidas.get(), 4);
    assert!(r.start() && r.resolve(Avisa(caidas.clone())) && r.start());
    drenar(&rt);
    assert!(r.reset());
    assert_eq!(caidas.get(), 5);
}

/// Un destructor puede volver a llamar a `reset` sobre el mismo recurso.
#[test]
fn reset_reentrante_desde_un_destructor() {
    #[derive(Clone)]
    struct Reentra(Arc<Mutex<Option<Resource<Reentra, String>>>>);
    impl PartialEq for Reentra {
        fn eq(&self, _: &Self) -> bool {
            false
        }
    }
    impl Drop for Reentra {
        fn drop(&mut self) {
            let resource = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(resource) = resource {
                assert!(!resource.reset());
            }
        }
    }
    let (hub, rt) = aislado();
    let r = Resource::<Reentra, String>::new_in(hub);
    let casilla = Arc::new(Mutex::new(None));
    assert!(r.start() && r.resolve(Reentra(Arc::clone(&casilla))));
    drenar(&rt);
    *casilla.lock().unwrap() = Some(r.clone());
    assert!(r.reset());
    assert!(casilla.lock().unwrap().is_none(), "el destructor corrió");
    assert!(matches!(r.snapshot(), ResourceState::Idle));
}
