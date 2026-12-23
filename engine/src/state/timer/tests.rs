//! Pruebas del temporizador, de los plazos sobre `Resource` y de sus fallos
//! (TAREA 014-B2).
//!
//! Dos modos. Con `Banco::simulado` no hay hilo: los plazos son de una hora y
//! solo vencen cuando la prueba llama a `vencer`, así que el orden entre el
//! vencimiento y lo demás lo decide la prueba. Con `Banco::real` corren el hilo y
//! el reloj verdaderos. Las esperas son por condición observable, con tope.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Barrier, mpsc};
use std::thread;
use std::time::Duration;

use super::*;
use crate::state::computed::Computed;
use crate::state::executor::test_support::{self, PauseGate, PausePoint};
use crate::state::executor::{
    self, Admission, ExecutorHandle, PoolConfig, RejectReason, SessionHandle,
};
use crate::state::resource::{CancelToken, Resource, ResourceState};
use crate::state::runtime::{ReactiveHub, StateRuntime};
use crate::state::task::{
    CancelReason, Interrupted, SlotOwner, TaskFailure, TaskHandle, TaskOptions, TaskOutcome,
    TaskPhase,
};

mod aislamiento;

const TOPE: Duration = Duration::from_secs(10);
const HORA: Duration = Duration::from_secs(3600);
const CORTO: Duration = Duration::from_millis(15);
const MARCA: &str = "QA_SECRET_ACCOUNT_A";

type Texto = Resource<String, String>;
type Estado = ResourceState<String, String>;

fn listo(texto: &str) -> Estado {
    ResourceState::Ready(texto.to_owned())
}

fn plazo(duracion: Duration) -> TaskOptions {
    TaskOptions {
        deadline: Some(duracion),
    }
}

fn sin_plazo() -> TaskOptions {
    TaskOptions::default()
}

fn vencida() -> Option<TaskOutcome> {
    Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded))
}

fn cancelada(motivo: CancelReason) -> Option<TaskOutcome> {
    Some(TaskOutcome::Cancelled(Interrupted::Cancelled(motivo)))
}

#[track_caller]
fn hasta(que: &str, mut condicion: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !condicion() {
        assert!(Instant::now() < limite, "no ocurrió: {que}");
        thread::yield_now();
    }
}

#[track_caller]
fn admitida(admision: Admission) -> TaskHandle {
    match admision {
        Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
        Admission::Rejected(motivo) => panic!("admisión rechazada: {motivo:?}"),
    }
}

/// Avisa cuando se destruye y anota en qué hilo.
struct Testigo(Arc<Mutex<Vec<String>>>);

impl Drop for Testigo {
    fn drop(&mut self) {
        let hilo = thread::current().name().unwrap_or("?").to_owned();
        self.0.lock().unwrap().push(hilo);
    }
}

fn testigo() -> (Testigo, Arc<Mutex<Vec<String>>>) {
    let hilos = Arc::new(Mutex::new(Vec::new()));
    (Testigo(Arc::clone(&hilos)), hilos)
}

/// Pool propio, en serie con las demás pruebas que crean pools. Al soltarse
/// comprueba que no quedan plazos, reservas ni hilos auxiliares.
struct Banco {
    executor: ExecutorHandle,
    session: SessionHandle,
    hub: Arc<ReactiveHub>,
    runtime: StateRuntime,
    _serie: MutexGuard<'static, ()>,
}

impl Banco {
    fn crear(workers: usize, cola: usize) -> Self {
        let serie = test_support::pool_serial_guard();
        test_support::clear();
        executor::reset_default_executor_for_tests();
        let executor = executor::test_executor(PoolConfig {
            workers,
            queue_capacity: cola,
            legacy_threads: 0,
        });
        let hub = Arc::new(ReactiveHub::new());
        Self {
            session: executor.open_session(),
            executor,
            runtime: StateRuntime::with_hub(Arc::clone(&hub)),
            hub,
            _serie: serie,
        }
    }

    fn real(workers: usize) -> Self {
        Self::crear(workers, 16)
    }

    fn simulado(workers: usize) -> Self {
        let banco = Self::crear(workers, 16);
        banco.executor.timer().set_manual();
        banco
    }

    fn recurso(&self) -> Texto {
        Texto::new_in(Arc::clone(&self.hub))
    }

    /// Recurso con un valor anterior publicado.
    fn con_valor(&self, valor: &str) -> Texto {
        let recurso = self.recurso();
        assert!(recurso.start() && recurso.resolve(valor.to_owned()));
        recurso
    }

    fn intentar(
        &self,
        recurso: &Texto,
        opciones: TaskOptions,
        tarea: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> Admission {
        recurso.load_cancellable_in(&self.session, opciones, tarea)
    }

    fn cargar(
        &self,
        recurso: &Texto,
        opciones: TaskOptions,
        tarea: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> TaskHandle {
        admitida(self.intentar(recurso, opciones, tarea))
    }

    /// Tarea que ignora la cancelación y retorna cuando se abre la compuerta (o
    /// se suelta). Vuelve con la tarea ya en ejecución.
    ///
    /// Con un plazo real y corto, un sistema cargado puede tardar más que el
    /// plazo en darle un worker: entonces vence en cola y se vuelve a intentar.
    fn bloqueada(
        &self,
        recurso: &Texto,
        opciones: TaskOptions,
        resultado: Result<&str, &str>,
    ) -> (TaskHandle, mpsc::Sender<()>) {
        let resultado = resultado.map(str::to_owned).map_err(str::to_owned);
        for _ in 0..100 {
            let (arranco, espera) = mpsc::channel();
            let (abrir, compuerta) = mpsc::channel::<()>();
            let resultado = resultado.clone();
            let handle = self.cargar(recurso, opciones, move |_| {
                let _ = arranco.send(());
                let _ = compuerta.recv();
                resultado
            });
            match espera.recv_timeout(TOPE) {
                Ok(()) => return (handle, abrir),
                Err(_) => assert_eq!(handle.outcome(), vencida(), "la tarea arranca"),
            }
        }
        panic!("la tarea no llegó a arrancar antes de su plazo");
    }

    /// Ocupa `n` workers con tareas sin plazo.
    fn ocupar(&self, n: usize) -> Vec<(Texto, TaskHandle, mpsc::Sender<()>)> {
        (0..n)
            .map(|_| {
                let recurso = self.recurso();
                let (handle, abrir) = self.bloqueada(&recurso, sin_plazo(), Ok("ocupa"));
                (recurso, handle, abrir)
            })
            .collect()
    }

    /// Reloj simulado: pasan dos horas de golpe.
    fn vencer(&self) {
        self.executor.tick(Instant::now() + 2 * HORA);
    }

    fn registrados(&self) -> usize {
        self.executor.timer().armed()
    }

    fn drenar(&self) {
        for _ in 0..32 {
            if !self.runtime.drain() && !self.runtime.has_pending() {
                return;
            }
        }
        panic!("el drenaje no se estabilizó");
    }

    fn pausar(&self, punto: PausePoint) -> Arc<PauseGate> {
        let puerta = PauseGate::new();
        test_support::install(punto, Arc::clone(&puerta));
        puerta
    }

    fn exigir_vacio(&self) {
        hasta("el pool queda vacío", || {
            let c = self.executor.counters();
            c.queued == 0 && c.enqueued == 0 && c.executing == 0 && self.executor.trash() == 0
        });
    }
}

impl Drop for Banco {
    fn drop(&mut self) {
        test_support::clear();
        let _ = self.executor.shutdown(TOPE);
        if !thread::panicking() {
            assert_eq!(self.registrados(), 0, "quedaron plazos registrados");
            assert_eq!(self.executor.helper_threads(), 0, "quedaron hilos");
            assert_eq!(self.executor.trash(), 0, "quedó basura");
        }
    }
}

// ───────────────────────── registro y vencimiento ─────────────────────────

/// Registro suelto, sin recurso ni pool.
fn registro(admision: Instant, duracion: Duration) -> Arc<TaskRecord> {
    Arc::new(TaskRecord::new(
        Box::new(|| TaskOutcome::Completed),
        plazo(duracion),
        admision,
    ))
}

#[test]
fn la_cola_extrae_en_orden_solo_lo_vencido() {
    let ahora = Instant::now();
    let mut cola = DeadlineQueue::default();
    let tareas: Vec<_> = [30, 10, 20]
        .map(|ms| registro(ahora, Duration::from_millis(ms)))
        .into();
    for tarea in &tareas {
        cola.insert(tarea.deadline().unwrap(), tarea.id(), Arc::downgrade(tarea));
    }
    let ms = |n| ahora + Duration::from_millis(n);
    assert_eq!(cola.next(), Some(ms(10)));
    assert!(
        cola.take_due(ms(9), 9).is_empty(),
        "un instante antes no vence"
    );
    // El instante exacto ya vence.
    let vencidas = cola.take_due(ms(20), 9);
    let ids: Vec<_> = vencidas
        .iter()
        .map(|(_, w)| w.upgrade().unwrap().id())
        .collect();
    assert_eq!(ids, [tareas[1].id(), tareas[2].id()]);
    assert_eq!(cola.next(), Some(ms(30)));
}

#[test]
fn plazos_iguales_se_extraen_todos_y_por_lotes() {
    let ahora = Instant::now();
    let mut cola = DeadlineQueue::default();
    let tareas: Vec<_> = (0..10).map(|_| registro(ahora, CORTO)).collect();
    for tarea in &tareas {
        cola.insert(tarea.deadline().unwrap(), tarea.id(), Arc::downgrade(tarea));
    }
    let limite = ahora + CORTO;
    let lotes: Vec<_> = std::iter::repeat_with(|| cola.take_due(limite, 4).len())
        .take(4)
        .collect();
    assert_eq!(lotes, [4, 4, 2, 0], "ninguno se pierde ni se repite");
}

#[test]
fn borrar_un_plazo_no_toca_a_otro_del_mismo_instante() {
    let ahora = Instant::now();
    let mut cola = DeadlineQueue::default();
    let (a, b) = (registro(ahora, CORTO), registro(ahora, CORTO));
    for tarea in [&a, &b] {
        cola.insert(tarea.deadline().unwrap(), tarea.id(), Arc::downgrade(tarea));
    }
    cola.remove(a.deadline().unwrap(), a.id());
    let quedan = cola.take_due(ahora + HORA, 9);
    assert_eq!(quedan.len(), 1);
    assert_eq!(quedan[0].1.upgrade().unwrap().id(), b.id());
}

#[test]
fn sin_plazo_no_se_crea_el_hilo() {
    let banco = Banco::real(2);
    let r = banco.recurso();
    let h = banco.cargar(&r, sin_plazo(), |_| Ok("a".into()));
    hasta("termina", || h.is_finished());
    assert_eq!(banco.executor.helper_threads(), 0);
    assert_eq!(banco.registrados(), 0);
}

#[test]
fn muchas_tareas_con_plazo_comparten_un_hilo() {
    let banco = Banco::real(2);
    let recursos: Vec<_> = (0..12).map(|_| banco.recurso()).collect();
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| banco.cargar(r, plazo(HORA), |_| Ok("a".into())))
        .collect();
    assert_eq!(banco.executor.helper_threads(), 1);
    hasta("terminan", || tareas.iter().all(TaskHandle::is_finished));
    assert_eq!(banco.executor.helper_threads(), 1);
}

#[test]
fn completar_antes_borra_el_registro() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    assert_eq!(banco.registrados(), 1);
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(banco.registrados(), 0);
    assert_eq!(r.snapshot_with_failure(), (listo("a"), None));
}

#[test]
fn un_plazo_anterior_adelanta_al_hilo_dormido() {
    let banco = Banco::real(2);
    let (lejano, cercano) = (banco.recurso(), banco.recurso());
    let (h1, _a) = banco.bloqueada(&lejano, plazo(HORA), Ok("a"));
    hasta("el hilo duerme", || {
        banco.executor.timer().lock().sleep != Sleep::Awake
    });
    let (h2, _b) = banco.bloqueada(&cercano, plazo(CORTO), Ok("b"));
    hasta("vence el cercano", || h2.outcome() == vencida());
    assert_eq!(h1.outcome(), None, "el lejano sigue");
    assert_eq!(banco.registrados(), 1);
}

#[test]
fn plazo_cero_se_admite_y_vence_sin_ejecutar() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let corridas = Arc::new(AtomicUsize::new(0));
    for _ in 0..20 {
        let c = Arc::clone(&corridas);
        let h = banco.cargar(&r, plazo(Duration::ZERO), move |_| {
            c.fetch_add(1, SeqCst);
            Ok("a".into())
        });
        hasta("vence", || h.outcome() == vencida() && !r.is_loading());
        assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
        hasta("se libera", || r.start() && r.cancel());
    }
    assert_eq!(corridas.load(SeqCst), 0);
}

#[test]
fn un_plazo_irrepresentable_equivale_a_no_tener() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(Duration::MAX), |token| {
        Ok(format!("{:?}", token.deadline()))
    });
    hasta("termina", || h.is_finished());
    assert_eq!(r.snapshot(), listo("None"), "la tarea puede comprobarlo");
}

#[test]
fn un_plazo_de_un_siglo_se_vigila_y_se_borra() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let (h, abrir) = banco.bloqueada(&r, plazo(Duration::from_secs(100 * 365 * 86_400)), Ok("a"));
    assert_eq!(banco.registrados(), 1);
    thread::sleep(CORTO);
    assert_eq!(h.outcome(), None);
    drop(abrir);
    hasta("termina", || h.is_finished());
    assert_eq!(banco.registrados(), 0);
}

#[test]
fn un_despertar_sin_causa_no_vence_nada_y_vuelve_a_dormir() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let (h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    let temporizador = banco.executor.timer();
    hasta("duerme", || temporizador.lock().sleep != Sleep::Awake);
    let antes = temporizador.wakeups();
    temporizador.wake_spuriously();
    hasta("despierta", || temporizador.wakeups() > antes);
    hasta("vuelve a dormir", || {
        temporizador.lock().sleep != Sleep::Awake
    });
    assert_eq!(h.outcome(), None);
    assert_eq!(banco.registrados(), 1);
}

#[test]
fn en_reposo_el_hilo_no_despierta() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(CORTO), |_| Ok("a".into()));
    hasta("termina", || h.is_finished());
    // Le queda un despertar: el del plazo que ya no existe.
    let temporizador = banco.executor.timer();
    hasta("duerme sin límite", || temporizador.is_asleep_forever());
    let antes = temporizador.wakeups();
    thread::sleep(Duration::from_millis(150));
    assert_eq!(temporizador.wakeups(), antes);
}

#[test]
fn un_lote_grande_vence_completo() {
    let banco = Banco::crear(1, 400);
    let ocupados = banco.ocupar(1);
    let recursos: Vec<_> = (0..3 * BATCH).map(|_| banco.recurso()).collect();
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| banco.cargar(r, plazo(CORTO), |_| Ok("a".into())))
        .collect();
    hasta("vencen todas", || {
        tareas.iter().all(|h| h.outcome() == vencida())
    });
    hasta("ninguna queda cargando", || {
        recursos.iter().all(|r| !r.is_loading())
    });
    assert!(!ocupados[0].1.is_finished());
    assert_eq!(banco.registrados(), 0);
}

// ───────────────────────── tareas en cola ─────────────────────────

#[test]
fn en_cola_vence_sin_worker_y_no_se_ejecuta() {
    let banco = Banco::real(1);
    let ocupados = banco.ocupar(1);
    let r = banco.recurso();
    let corrio = Arc::new(AtomicBool::new(false));
    let c = Arc::clone(&corrio);
    let h = banco.cargar(&r, plazo(CORTO), move |_| {
        c.store(true, SeqCst);
        Ok("a".into())
    });
    hasta("vence", || h.is_finished() && !r.is_loading());
    assert_eq!(h.outcome(), vencida());
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Idle, Some(TaskFailure::TimedOut))
    );
    assert!(!ocupados[0].1.is_finished(), "el worker sigue ocupado");
    drop(ocupados);
    banco.exigir_vacio();
    assert!(!corrio.load(SeqCst));
}

#[test]
fn una_cola_llena_de_vencidas_vuelve_a_admitir() {
    let banco = Banco::crear(1, 4);
    let _ocupados = banco.ocupar(1);
    let recursos: Vec<_> = (0..4).map(|_| banco.recurso()).collect();
    for r in &recursos {
        banco.cargar(r, plazo(CORTO), |_| Ok("a".into()));
    }
    let otro = banco.recurso();
    let lleno = banco.intentar(&otro, sin_plazo(), |_| Ok("b".into()));
    // Con el sistema cargado pudieron vencer antes de este intento.
    if let Admission::Rejected(motivo) = lleno {
        assert_eq!(motivo, RejectReason::QueueFull);
    }
    // Sin que se libere ningún worker.
    hasta("la cola se libera", || {
        banco.executor.counters().queued <= 1
    });
    let nuevo = banco.recurso();
    banco.cargar(&nuevo, sin_plazo(), |_| Ok("c".into()));
}

#[test]
fn pendiente_que_vence_no_toca_a_la_activa_vigente() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (activa, abrir) = banco.bloqueada(&r, sin_plazo(), Ok("activa"));
    let pendiente = banco.cargar(&r, plazo(HORA), |_| Ok("pendiente".into()));
    banco.vencer();
    assert_eq!(pendiente.outcome(), vencida());
    assert_eq!(activa.outcome(), None);
    assert_eq!(r.snapshot_with_failure(), (ResourceState::Loading, None));
    drop(abrir);
    hasta("termina", || activa.is_finished());
    assert_eq!(r.snapshot_with_failure(), (listo("activa"), None));
}

#[test]
fn reintento_que_espera_a_una_vencida_viva_tambien_vence() {
    // La espera es ASYNC-005: la carga nueva no arranca hasta que retorna la
    // vencida. Su plazo corre igual y su causa es la que se ve.
    let banco = Banco::simulado(2);
    let r = banco.recurso();
    let (vieja, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("tarde"));
    banco.vencer();
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
    let reintento = banco.cargar(&r, plazo(HORA), |_| Ok("b".into()));
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Idle, None),
        "aceptar el reintento limpia la causa anterior"
    );
    banco.vencer();
    assert_eq!(reintento.outcome(), vencida());
    assert!(!vieja.is_finished());
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
}

#[test]
fn activa_en_cola_que_vence_promueve_a_la_pendiente() {
    let banco = Banco::simulado(1);
    let ocupados = banco.ocupar(1);
    let r = banco.recurso();
    let activa = banco.cargar(&r, plazo(HORA), |_| Ok("activa".into()));
    let pendiente = banco.cargar(&r, sin_plazo(), |_| Ok("pendiente".into()));
    banco.vencer();
    assert_eq!(activa.outcome(), vencida());
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Loading, None),
        "la que sigue ya está en curso: no es un fallo del recurso"
    );
    drop(ocupados);
    hasta("termina", || pendiente.is_finished());
    assert_eq!(r.snapshot(), listo("pendiente"));
}

#[test]
fn el_worker_que_reclama_una_vencida_deja_la_misma_causa() {
    // Sin hilo que la venza antes: decide el worker al sacarla de la cola.
    let banco = Banco::simulado(1);
    let ocupados = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let h = banco.cargar(&r, plazo(Duration::from_nanos(1)), |_| {
        panic!("no debe correr")
    });
    assert_eq!(h.phase(), TaskPhase::Queued);
    drop(ocupados);
    hasta("sale de Loading", || h.is_finished() && !r.is_loading());
    assert_eq!(h.outcome(), vencida());
    assert_eq!(
        r.snapshot_with_failure(),
        (listo("viejo"), Some(TaskFailure::TimedOut))
    );
    assert_eq!(banco.registrados(), 0);
}

#[test]
fn pendiente_vencida_al_promover_deja_la_causa() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (activa, abrir) = banco.bloqueada(&r, sin_plazo(), Ok("activa"));
    let pendiente = banco.cargar(&r, plazo(Duration::from_nanos(1)), |_| {
        panic!("no debe correr")
    });
    assert!(activa.cancel());
    drop(abrir);
    hasta("se retira", || {
        pendiente.is_finished() && r.failure().is_some()
    });
    assert_eq!(pendiente.outcome(), vencida());
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Idle, Some(TaskFailure::TimedOut))
    );
}

#[test]
fn pendiente_vencida_no_opina_sobre_un_vuelo_posterior() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    r.set_test_legacy_limit(4);
    let (activa, _abrir) = banco.bloqueada(&r, sin_plazo(), Ok("activa"));
    assert!(activa.cancel());
    let pendiente = banco.cargar(&r, plazo(HORA), |_| Ok("pendiente".into()));
    // `load_with` no espera el lugar del ejecutor.
    assert!(r.load_with(|| Ok("posterior".into())));
    hasta("publica", || !r.is_loading());
    banco.vencer();
    assert_eq!(pendiente.outcome(), vencida());
    assert_eq!(r.snapshot_with_failure(), (listo("posterior"), None));
}

// ───────────────────────── tareas en ejecución ─────────────────────────

#[test]
fn en_ejecucion_sale_de_loading_sin_fin_fisico() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let (h, _abrir) = banco.bloqueada(&r, plazo(CORTO), Ok("tarde"));
    hasta("sale de Loading", || !r.is_loading());
    assert_eq!(h.outcome(), vencida());
    assert_eq!(h.phase(), TaskPhase::Running, "la operación no se detuvo");
    assert!(h.report().is_none());
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
}

#[test]
fn un_exito_tardio_no_se_publica() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("tarde"));
    banco.vencer();
    let version = r.state().version();
    drop(abrir);
    hasta("retorna", || h.is_finished());
    banco.exigir_vacio();
    assert_eq!(h.outcome(), vencida());
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Idle, Some(TaskFailure::TimedOut))
    );
    assert_eq!(
        r.state().version(),
        version,
        "el retorno no toca el recurso"
    );
}

#[test]
fn un_error_tardio_no_se_publica() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Err("tarde"));
    banco.vencer();
    drop(abrir);
    hasta("retorna", || h.is_finished());
    banco.exigir_vacio();
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Idle, Some(TaskFailure::TimedOut))
    );
}

#[test]
fn la_tarea_ve_el_vencimiento_en_su_token() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let mut plazo_de_prueba = CORTO;
    loop {
        let (vio, visto) = mpsc::channel();
        let h = banco.cargar(&r, plazo(plazo_de_prueba), move |token| {
            hasta("el token avisa", || token.is_cancelled());
            let _ = vio.send(token.check());
            Err("dejé de trabajar".into())
        });
        hasta("retorna", || h.is_finished() && !r.is_loading());
        assert_eq!(
            r.snapshot_with_failure(),
            (ResourceState::Idle, Some(TaskFailure::TimedOut))
        );
        // Sin respuesta: venció en cola antes de tener un worker.
        if let Ok(aviso) = visto.try_recv() {
            assert_eq!(aviso, Err(Interrupted::DeadlineExceeded));
            return;
        }
        plazo_de_prueba *= 2;
    }
}

#[test]
fn vencer_una_recarga_conserva_el_valor_y_explica_por_que() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let (_h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("nuevo"));
    banco.vencer();
    assert_eq!(
        r.snapshot_with_failure(),
        (listo("viejo"), Some(TaskFailure::TimedOut))
    );
}

#[test]
fn la_vencida_ocupa_su_lugar_hasta_que_retorna() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("tarde"));
    banco.vencer();
    assert_eq!(banco.executor.counters().executing, 1);
    assert!(!r.start(), "el lugar sigue ocupado");
    drop(abrir);
    hasta("retorna", || h.is_finished());
    hasta("se libera", || r.start());
}

#[test]
fn un_panico_despues_de_vencer_no_cambia_la_causa() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (abrir, compuerta) = mpsc::channel::<()>();
    let (arranco, espera) = mpsc::channel();
    let h = banco.cargar(&r, plazo(HORA), move |_| {
        let _ = arranco.send(());
        let _ = compuerta.recv();
        panic!("tarde")
    });
    espera.recv_timeout(TOPE).unwrap();
    banco.vencer();
    drop(abrir);
    hasta("retorna", || h.is_finished());
    banco.exigir_vacio();
    assert_eq!(h.outcome(), vencida());
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
}

#[test]
fn una_tarea_suelta_sin_recurso_tambien_vence() {
    let banco = Banco::real(1);
    let (abrir, compuerta) = mpsc::channel::<()>();
    let corriendo = admitida(executor::submit(&banco.session, plazo(CORTO), move || {
        let _ = compuerta.recv();
        TaskOutcome::Completed
    }));
    let (testigo, soltado) = testigo();
    let en_cola = admitida(executor::submit(&banco.session, plazo(CORTO), move || {
        drop(testigo);
        TaskOutcome::Completed
    }));
    hasta("vencen", || {
        corriendo.outcome() == vencida() && en_cola.outcome() == vencida()
    });
    hasta("se suelta la que estaba en cola", || {
        !soltado.lock().unwrap().is_empty()
    });
    drop(abrir);
    hasta("retorna", || corriendo.is_finished());
}

// ───────────────────────── workers saturados ─────────────────────────

#[test]
fn con_los_cuatro_workers_bloqueados_vence_la_quinta() {
    let banco = Banco::real(4);
    let ocupados = banco.ocupar(4);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(CORTO), |_| Ok("a".into()));
    hasta("vence", || r.failure() == Some(TaskFailure::TimedOut));
    assert_eq!(h.outcome(), vencida());
    assert!(ocupados.iter().all(|(_, h, _)| !h.is_finished()));
    assert_eq!(banco.executor.counters().executing, 4);
}

#[test]
fn las_cuatro_bloqueadas_vencen_por_su_cuenta() {
    let banco = Banco::real(4);
    let cargas: Vec<_> = (0..4)
        .map(|_| {
            let r = banco.recurso();
            let (h, abrir) = banco.bloqueada(&r, plazo(CORTO), Ok("tarde"));
            (r, h, abrir)
        })
        .collect();
    hasta("vencen", || {
        cargas
            .iter()
            .all(|(r, ..)| r.failure() == Some(TaskFailure::TimedOut))
    });
    assert!(
        cargas
            .iter()
            .all(|(_, h, _)| h.phase() == TaskPhase::Running)
    );
}

#[test]
fn sin_worker_libre_las_capturas_se_sueltan_en_el_hilo_de_limpieza() {
    let banco = Banco::real(1);
    let ocupados = banco.ocupar(1);
    let r = banco.recurso();
    let (testigo, soltado) = testigo();
    banco.cargar(&r, plazo(CORTO), move |_| {
        drop(testigo);
        Ok("a".into())
    });
    hasta("se suelta", || !soltado.lock().unwrap().is_empty());
    assert_eq!(*soltado.lock().unwrap(), ["nui-limpieza"]);
    assert_eq!(banco.executor.helper_threads(), 2);
    assert!(!ocupados[0].1.is_finished());
    // Otra saturación usa el mismo hilo.
    let h = banco.cargar(&banco.recurso(), plazo(CORTO), |_| Ok("a".into()));
    hasta("vence", || h.is_finished());
    assert_eq!(banco.executor.helper_threads(), 2);
}

#[test]
fn con_un_worker_libre_no_hace_falta_otro_hilo() {
    let banco = Banco::simulado(2);
    let r = banco.recurso();
    let (testigo, soltado) = testigo();
    let (_h, _abrir) = banco.bloqueada(&r, sin_plazo(), Ok("activa"));
    // Pendiente: no necesita worker para existir ni para vencer.
    banco.cargar(&r, plazo(HORA), move |_| {
        drop(testigo);
        Ok("a".into())
    });
    hasta("hay un worker libre", || banco.executor.idle_workers() == 1);
    banco.vencer();
    hasta("se suelta", || !soltado.lock().unwrap().is_empty());
    assert!(soltado.lock().unwrap()[0].starts_with("nui-worker"));
    assert_eq!(banco.executor.helper_threads(), 0);
}

#[test]
fn un_destructor_bloqueado_no_retrasa_otros_plazos() {
    struct Lento(mpsc::Receiver<()>, mpsc::Sender<()>);
    impl Drop for Lento {
        fn drop(&mut self) {
            let _ = self.1.send(());
            let _ = self.0.recv();
        }
    }
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let (abrir, compuerta) = mpsc::channel();
    let (entro, espera) = mpsc::channel();
    let lento = Lento(compuerta, entro);
    let primero = banco.recurso();
    banco.cargar(&primero, plazo(CORTO), move |_| {
        drop(lento);
        Ok("a".into())
    });
    espera.recv_timeout(TOPE).expect("el destructor empezó");
    for _ in 0..5 {
        let r = banco.recurso();
        banco.cargar(&r, plazo(CORTO), |_| Ok("a".into()));
        hasta("vence igual", || r.failure() == Some(TaskFailure::TimedOut));
    }
    drop(abrir);
}

#[test]
fn sin_hilo_de_limpieza_lo_suelta_el_primer_worker_libre() {
    let banco = Banco::real(1);
    // El temporizador ya existe cuando empiezan a fallar los hilos.
    let previa = banco.cargar(&banco.recurso(), plazo(HORA), |_| Ok("a".into()));
    hasta("termina", || previa.is_finished());
    banco.executor.fail_helpers(true);
    let ocupados = banco.ocupar(1);
    let r = banco.recurso();
    let (testigo, soltado) = testigo();
    let h = banco.cargar(&r, plazo(CORTO), move |_| {
        drop(testigo);
        Ok("a".into())
    });
    hasta("vence igual", || h.is_finished() && r.failure().is_some());
    hasta("queda para después", || banco.executor.trash() == 1);
    assert!(soltado.lock().unwrap().is_empty());
    drop(ocupados);
    hasta("se suelta", || !soltado.lock().unwrap().is_empty());
    assert!(soltado.lock().unwrap()[0].starts_with("nui-worker"));
}

#[test]
fn un_destructor_que_entra_en_panico_no_mata_al_worker() {
    struct Explota;
    impl Drop for Explota {
        fn drop(&mut self) {
            panic!("destructor sintético");
        }
    }
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let ocupados = banco.ocupar(1);
    let bomba = Explota;
    banco.executor.fail_helpers(true);
    banco.cargar(&r, plazo(HORA), move |_| {
        std::mem::forget(bomba);
        Ok("a".into())
    });
    banco.vencer();
    drop(ocupados);
    let otro = banco.recurso();
    let h = banco.cargar(&otro, sin_plazo(), |_| Ok("sigue vivo".into()));
    hasta("el worker atiende", || h.is_finished());
    assert_eq!(otro.snapshot(), listo("sigue vivo"));
    banco.exigir_vacio();
}

// ───────────────────────── carreras ─────────────────────────

/// Lo que se ve en el recurso y el resultado de la tarea cuentan lo mismo.
#[track_caller]
fn coherente(r: &Texto, h: &TaskHandle) {
    let (estado, causa) = r.snapshot_with_failure();
    match h.outcome().expect("toda tarea tiene resultado") {
        TaskOutcome::Completed => assert_eq!((estado, causa), (listo("a"), None)),
        TaskOutcome::Cancelled(Interrupted::DeadlineExceeded) => {
            assert_eq!(
                (estado, causa),
                (ResourceState::Idle, Some(TaskFailure::TimedOut))
            );
        }
        TaskOutcome::Cancelled(Interrupted::Cancelled(_)) => {
            assert_eq!((estado, causa), (ResourceState::Idle, None));
        }
        otro => panic!("resultado inesperado: {otro:?}"),
    }
}

/// Ejecuta las acciones a la vez, cada una en su hilo.
fn a_la_vez(acciones: Vec<Box<dyn FnOnce() + Send + '_>>) {
    let barrera = Barrier::new(acciones.len());
    thread::scope(|s| {
        for accion in acciones {
            let barrera = &barrera;
            s.spawn(move || {
                barrera.wait();
                accion();
            });
        }
    });
}

const VUELTAS: usize = 60;

#[test]
fn si_la_publicacion_gana_el_plazo_no_la_revierte() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(HORA), |_| Ok("a".into()));
    hasta("publica", || !r.is_loading());
    // El outcome se decide con la publicación, aunque el worker no haya vuelto.
    assert_eq!(h.outcome(), Some(TaskOutcome::Completed));
    banco.vencer();
    assert!(!h.record_for_test().expire(), "ya tiene resultado");
    coherente(&r, &h);
}

#[test]
fn si_el_plazo_gana_antes_de_publicar_el_exito_se_descarta() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let puerta = banco.pausar(PausePoint::PublishAfterLatchCheck);
    let h = banco.cargar(&r, plazo(HORA), |_| Ok("a".into()));
    puerta.wait_reached();
    banco.vencer();
    test_support::clear();
    puerta.release();
    hasta("retorna", || h.is_finished());
    assert_eq!(h.outcome(), vencida());
    assert_eq!(
        r.snapshot_with_failure(),
        (listo("viejo"), Some(TaskFailure::TimedOut))
    );
}

#[test]
fn si_el_plazo_gana_antes_de_publicar_el_error_se_descarta() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let puerta = banco.pausar(PausePoint::PublishAfterLatchCheck);
    let h = banco.cargar(&r, plazo(HORA), |_| Err("de negocio".into()));
    puerta.wait_reached();
    banco.vencer();
    test_support::clear();
    puerta.release();
    hasta("retorna", || h.is_finished());
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Idle, Some(TaskFailure::TimedOut))
    );
}

#[test]
fn el_reloj_se_vuelve_a_leer_dentro_de_la_publicacion() {
    // El plazo se cumple entre el primer chequeo y la sección que publica, y el
    // temporizador todavía no llegó.
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let puerta = banco.pausar(PausePoint::PublishAfterLatchCheck);
    let h = banco.cargar(&r, plazo(Duration::from_millis(500)), |_| Ok("a".into()));
    puerta.wait_reached();
    let limite = h.record_for_test().deadline().unwrap();
    hasta("se cumple el plazo", || Instant::now() >= limite);
    test_support::clear();
    puerta.release();
    hasta("retorna", || h.is_finished());
    coherente(&r, &h);
    assert_eq!(h.outcome(), vencida());
    assert_eq!(banco.registrados(), 0);
}

#[test]
fn vencer_contra_terminar_tiene_un_solo_resultado() {
    let banco = Banco::simulado(1);
    let mut vencidas = 0;
    for _ in 0..VUELTAS {
        let r = banco.recurso();
        let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(move || drop(abrir)),
        ]);
        hasta("retorna", || h.is_finished());
        coherente(&r, &h);
        vencidas += usize::from(h.outcome() == vencida());
    }
    println!("vencidas {vencidas} de {VUELTAS}");
}

#[test]
fn vencer_contra_reclamar_ejecuta_a_lo_sumo_una_vez() {
    let banco = Banco::simulado(1);
    for _ in 0..VUELTAS {
        let ocupados = banco.ocupar(1);
        let r = banco.recurso();
        let corridas = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&corridas);
        let h = banco.cargar(&r, plazo(HORA), move |_| {
            c.fetch_add(1, SeqCst);
            Ok("a".into())
        });
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(move || drop(ocupados)),
        ]);
        hasta("termina", || h.is_finished() && !r.is_loading());
        banco.exigir_vacio();
        coherente(&r, &h);
        let n = corridas.load(SeqCst);
        assert!(n <= 1);
        assert!(
            n == 1 || h.outcome() == vencida(),
            "completó sin ejecutarse"
        );
    }
}

#[test]
fn vencer_contra_cancelar_dos_veces_tiene_un_solo_ganador() {
    let banco = Banco::simulado(1);
    for _ in 0..VUELTAS {
        let r = banco.recurso();
        let (h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
        let ganadores = AtomicUsize::new(0);
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(|| {
                ganadores.fetch_add(usize::from(h.cancel()), SeqCst);
            }),
            Box::new(|| {
                ganadores.fetch_add(usize::from(r.cancel()), SeqCst);
            }),
        ]);
        let por_plazo = usize::from(h.outcome() == vencida());
        assert_eq!(ganadores.load(SeqCst) + por_plazo, 1);
        coherente(&r, &h);
        assert_eq!(banco.registrados(), 0);
    }
}

#[test]
fn vencer_contra_reset_deja_idle_y_sin_causa() {
    let banco = Banco::simulado(1);
    for _ in 0..VUELTAS {
        let r = banco.con_valor("viejo");
        let (_h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(|| {
                r.reset();
            }),
        ]);
        assert_eq!(r.snapshot_with_failure(), (ResourceState::Idle, None));
        assert_eq!(banco.registrados(), 0);
    }
}

#[test]
fn vencer_contra_cerrar_la_sesion_no_pierde_tareas() {
    let banco = Banco::simulado(1);
    for _ in 0..VUELTAS {
        let ocupados = banco.ocupar(1);
        let sesion = banco.executor.open_session();
        let r = banco.recurso();
        let h = admitida(r.load_cancellable_in(&sesion, plazo(HORA), |_| Ok("a".into())));
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(|| {
                sesion.close(TOPE);
            }),
        ]);
        assert!(h.outcome() == vencida() || h.outcome() == cancelada(CancelReason::Shutdown));
        coherente(&r, &h);
        assert_eq!(
            banco.executor.session_count(),
            2,
            "la sesión cerrada se retiró"
        );
        drop(ocupados);
        banco.exigir_vacio();
    }
}

#[test]
fn vencer_contra_desmontar_el_scope() {
    let banco = Banco::simulado(1);
    for _ in 0..VUELTAS {
        let r = banco.recurso();
        let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(|| {
                let _ = h.cancel_scope_dismounted();
            }),
        ]);
        // Si el otro tenía el recurso, desmontar no espera: lo publica otro hilo.
        hasta("se publica", || h.outcome().is_some());
        assert!(
            h.outcome() == vencida() || h.outcome() == cancelada(CancelReason::ScopeDismounted)
        );
        coherente(&r, &h);
        drop(abrir);
        hasta("retorna", || h.is_finished());
        coherente(&r, &h);
    }
}

#[test]
fn vencer_contra_una_carga_nueva_no_toca_a_la_nueva() {
    let banco = Banco::simulado(1);
    for _ in 0..VUELTAS {
        let r = banco.recurso();
        let (vieja, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("vieja"));
        let nueva = Mutex::new(None);
        a_la_vez(vec![
            Box::new(|| banco.vencer()),
            Box::new(|| {
                let h = banco.cargar(&r, sin_plazo(), |_| Ok("a".into()));
                *nueva.lock().unwrap() = Some(h);
            }),
        ]);
        drop(abrir);
        let nueva = nueva.into_inner().unwrap().unwrap();
        hasta("termina la nueva", || nueva.is_finished());
        assert_eq!(vieja.outcome(), vencida());
        coherente(&r, &nueva);
        assert_eq!(nueva.outcome(), Some(TaskOutcome::Completed));
    }
}

#[test]
fn vencer_contra_cerrar_el_pool() {
    for _ in 0..12 {
        let banco = Banco::real(2);
        let r = banco.recurso();
        let (h, abrir) = banco.bloqueada(&r, plazo(Duration::from_millis(3)), Ok("a"));
        let limite = h.record_for_test().deadline().unwrap();
        hasta("está por vencer", || {
            Instant::now() + Duration::from_micros(300) >= limite
        });
        let cierre = {
            let executor = banco.executor.clone();
            thread::spawn(move || executor.shutdown(TOPE))
        };
        hasta("tiene resultado", || h.outcome().is_some());
        drop(abrir);
        let informe = cierre.join().unwrap();
        assert_eq!(informe.still_running, 0);
        assert!(h.outcome() == vencida() || h.outcome() == cancelada(CancelReason::Shutdown));
        assert_eq!(banco.executor.helper_threads(), 0);
    }
}

#[test]
fn el_resultado_y_el_estado_se_ven_a_la_vez() {
    #[derive(Clone, Copy, Debug)]
    enum Fin {
        Vence,
        VenceEnCola,
        Cancela,
        CancelaEnCola,
        Resetea,
        Termina,
        Panico,
    }
    use Fin::{Cancela, CancelaEnCola, Panico, Resetea, Termina, Vence, VenceEnCola};
    let banco = Banco::simulado(2);
    for fin in [
        Vence,
        VenceEnCola,
        Cancela,
        CancelaEnCola,
        Resetea,
        Termina,
        Panico,
    ] {
        for vuelta in 0..50 {
            let r = banco.recurso();
            let en_cola = matches!(fin, VenceEnCola | CancelaEnCola);
            let ocupados = en_cola.then(|| banco.ocupar(2));
            let (h, abrir) = if ocupados.is_some() {
                let h = banco.cargar(&r, plazo(HORA), |_| Ok("a".into()));
                (h, mpsc::channel().0)
            } else if matches!(fin, Panico) {
                let (abrir, espera) = mpsc::channel::<()>();
                let h = banco.cargar(&r, plazo(HORA), move |_| {
                    let _ = espera.recv();
                    // Sin pasar por el panic hook: son 50 vueltas.
                    std::panic::resume_unwind(Box::new("sintético"))
                });
                (h, abrir)
            } else {
                banco.bloqueada(&r, plazo(HORA), Ok("a"))
            };
            let listos = Barrier::new(3);
            thread::scope(|s| {
                s.spawn(|| {
                    listos.wait();
                    while h.outcome().is_none() {
                        std::hint::spin_loop();
                    }
                    assert!(!r.is_loading(), "{fin:?} {vuelta}: resultado con Loading");
                });
                s.spawn(|| {
                    listos.wait();
                    while r.is_loading() {
                        std::hint::spin_loop();
                    }
                    assert!(h.outcome().is_some(), "{fin:?} {vuelta}: sin resultado");
                });
                listos.wait();
                match fin {
                    Vence | VenceEnCola => banco.vencer(),
                    Cancela | CancelaEnCola => assert!(h.cancel()),
                    Resetea => assert!(r.reset()),
                    Termina | Panico => drop(abrir),
                }
            });
        }
    }
}

#[test]
fn registrar_una_tarea_que_ya_termino_no_deja_el_plazo() {
    let banco = Banco::simulado(1);
    let temporizador = banco.executor.timer();
    // Terminó entre la admisión y el registro.
    let tarea = registro(Instant::now(), HORA);
    assert!(tarea.expire());
    temporizador.arm(&tarea);
    assert_eq!(temporizador.armed(), 0);
    // Y a la vez que se registra.
    for _ in 0..VUELTAS {
        let tarea = registro(Instant::now(), HORA);
        a_la_vez(vec![
            Box::new(|| temporizador.arm(&tarea)),
            Box::new(|| {
                tarea.expire();
            }),
        ]);
        assert_eq!(temporizador.armed(), 0);
    }
}

// ───────────────────────── cancelación, reset y cuentas ─────────────────────────

#[test]
fn cancelar_borra_el_plazo_en_cualquier_fase() {
    let banco = Banco::simulado(1);
    let (r1, r2) = (banco.recurso(), banco.recurso());
    let (corriendo, _abrir) = banco.bloqueada(&r1, plazo(HORA), Ok("a"));
    let pendiente = banco.cargar(&r1, plazo(HORA), |_| Ok("b".into()));
    let en_cola = banco.cargar(&r2, plazo(HORA), |_| Ok("c".into()));
    assert_eq!(banco.registrados(), 3);
    for (i, h) in [pendiente, en_cola, corriendo].iter().enumerate() {
        assert!(h.cancel());
        assert_eq!(banco.registrados(), 2 - i);
    }
    banco.vencer();
    assert_eq!(r1.failure(), None, "cancelar no es un fallo");
}

#[test]
fn cancelacion_masiva_de_plazos_lejanos_no_deja_nada() {
    let banco = Banco::crear(1, 2_000);
    let _ocupados = banco.ocupar(1);
    let recursos: Vec<_> = (0..2_000).map(|_| banco.recurso()).collect();
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| banco.cargar(r, plazo(HORA), |_| Ok("a".into())))
        .collect();
    assert_eq!(banco.registrados(), 2_000);
    assert!(tareas.iter().all(TaskHandle::cancel));
    assert_eq!(banco.registrados(), 0);
    assert_eq!(banco.executor.helper_threads(), 1);
}

#[test]
fn reset_borra_los_plazos_de_activa_y_pendiente() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let (h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    banco.cargar(&r, plazo(HORA), |_| Ok("b".into()));
    assert_eq!(banco.registrados(), 2);
    assert!(r.reset());
    assert_eq!(banco.registrados(), 0);
    banco.vencer();
    assert_eq!(h.outcome(), cancelada(CancelReason::Explicit));
    assert_eq!(r.snapshot_with_failure(), (ResourceState::Idle, None));
}

#[test]
fn reset_limpia_la_causa_y_avisa_una_vez() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (_h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    banco.vencer();
    banco.drenar();
    let avisos = Arc::new(AtomicUsize::new(0));
    let a = Arc::clone(&avisos);
    let _sub = r.state().subscribe(move |_| {
        a.fetch_add(1, SeqCst);
    });
    let clon = r.clone();
    assert!(r.reset(), "había un fallo que descartar");
    banco.drenar();
    assert_eq!(clon.failure(), None);
    assert_eq!(avisos.load(SeqCst), 1);
    assert!(!r.reset());
    banco.drenar();
    assert_eq!(avisos.load(SeqCst), 1, "repetirlo no avisa");
}

/// Cómo termina la operación de A después de que B ya entró.
#[derive(Clone, Copy, Debug)]
enum FinDeA {
    Vence,
    ExitoTardio,
    ErrorTardio,
    Panico,
}

#[test]
fn nada_de_la_cuenta_a_llega_a_la_cuenta_b() {
    use FinDeA::{ErrorTardio, ExitoTardio, Panico, Vence};
    let banco = Banco::simulado(3);
    let compartido = banco.recurso();
    compartido.set_test_legacy_limit(8);
    compartido.state().mark_sensitive();
    for fin in [Vence, ExitoTardio, ErrorTardio, Panico].repeat(5) {
        // A deja un valor y una operación bloqueada con plazo.
        assert!(compartido.start() && compartido.resolve(format!("{MARCA} valor")));
        let (abrir, compuerta) = mpsc::channel::<()>();
        let (arranco, espera) = mpsc::channel();
        let de_a = banco.cargar(&compartido, plazo(HORA), move |_| {
            let _ = arranco.send(());
            let _ = compuerta.recv();
            match fin {
                Vence | ExitoTardio => Ok(format!("{MARCA} tarde")),
                ErrorTardio => Err(format!("{MARCA} error")),
                Panico => panic!("{MARCA} pánico"),
            }
        });
        espera.recv_timeout(TOPE).unwrap();
        // A cierra sesión; B usa el mismo recurso por la vía que no espera el
        // lugar de A (ASYNC-005) y uno nuevo por el ejecutor.
        let clon = compartido.clone();
        assert!(compartido.reset());
        assert!(compartido.load_with(|| Ok("de B".into())));
        let nuevo = banco.recurso();
        let (de_b, abrir_b) = banco.bloqueada(&nuevo, plazo(3 * HORA), Ok("a"));
        banco.vencer();
        assert_eq!(de_b.outcome(), None, "el plazo de A no cancela a B");
        drop(abrir);
        hasta("retorna A", || de_a.is_finished());
        drop(abrir_b);
        hasta("terminan las de B", || {
            de_b.is_finished() && !compartido.is_loading()
        });
        coherente(&nuevo, &de_b);
        assert_eq!(
            clon.snapshot_with_failure(),
            (listo("de B"), None),
            "{fin:?}"
        );
        let diagnostico = format!("{:?} {:?} {clon:?}", de_a.outcome(), de_a.report());
        assert!(!diagnostico.contains(MARCA), "{fin:?}: {diagnostico}");
        // Una carga cancelada de B vuelve a lo de B, nunca a lo de A.
        hasta("el lugar de A se libera", || clon.start());
        assert!(clon.cancel());
        assert_eq!(clon.snapshot(), listo("de B"));
        assert!(compartido.reset());
    }
}

#[test]
fn el_plazo_de_una_generacion_no_alcanza_a_la_siguiente() {
    let banco = Banco::simulado(2);
    let r = banco.recurso();
    for i in 0..30 {
        let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
        match i % 3 {
            0 => assert!(r.reset()),
            1 => assert!(h.cancel()),
            _ => {
                banco.vencer();
                assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
            }
        }
        drop(abrir);
        hasta("retorna", || h.is_finished());
        let siguiente = banco.cargar(&r, sin_plazo(), |_| Ok("a".into()));
        banco.vencer();
        hasta("termina", || siguiente.is_finished());
        coherente(&r, &siguiente);
    }
    assert_eq!(banco.registrados(), 0);
}

#[test]
fn soltar_el_recurso_cancela_su_plazo_y_libera_todo() {
    let banco = Banco::simulado(1);
    let _ocupados = banco.ocupar(1);
    let r = banco.recurso();
    let (testigo, soltado) = testigo();
    let h = banco.cargar(&r, plazo(HORA), move |_| {
        drop(testigo);
        Ok("a".into())
    });
    let nucleo = Arc::downgrade(&r.share_internal());
    drop(r);
    assert_eq!(h.outcome(), cancelada(CancelReason::OwnerDropped));
    assert_eq!(banco.registrados(), 0);
    assert_eq!(soltado.lock().unwrap().len(), 1);
    assert!(nucleo.upgrade().is_none(), "nadie retiene el recurso");
}

// ───────────────────────── fallos observables ─────────────────────────

#[test]
fn la_causa_es_reactiva() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let lectura = r.clone();
    let texto = Computed::new(move || format!("{:?}", lectura.snapshot_with_failure()));
    banco.drenar();
    let (_h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    banco.drenar();
    assert_eq!(texto.get(), "(Loading, None)");
    banco.vencer();
    banco.drenar();
    assert_eq!(texto.get(), "(Idle, Some(TimedOut))");
    // El estado sigue en `Idle`: solo cambia la causa.
    banco.cargar(&r, sin_plazo(), |_| Ok("b".into()));
    banco.drenar();
    assert_eq!(texto.get(), "(Idle, None)");
}

#[test]
fn un_panico_se_ve_en_el_recurso_y_no_pisa_el_valor() {
    let banco = Banco::real(1);
    let r = banco.con_valor("viejo");
    let h = banco.cargar(&r, sin_plazo(), |_| panic!("sintético"));
    hasta("termina", || h.is_finished());
    assert_eq!(
        r.snapshot_with_failure(),
        (listo("viejo"), Some(TaskFailure::Panicked))
    );
}

#[test]
fn un_rechazo_se_ve_salvo_que_haya_otra_carga_en_curso() {
    let banco = Banco::crear(1, 1);
    let _ocupados = banco.ocupar(1);
    let en_curso = banco.recurso();
    banco.cargar(&en_curso, sin_plazo(), |_| Ok("a".into())); // llena la cola
    let r = banco.con_valor("viejo");
    let lleno = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
    assert!(matches!(
        lleno,
        Admission::Rejected(RejectReason::QueueFull)
    ));
    assert_eq!(
        r.snapshot_with_failure(),
        (
            listo("viejo"),
            Some(TaskFailure::Rejected(RejectReason::QueueFull))
        )
    );
    let otra = banco.intentar(&en_curso, sin_plazo(), |_| Ok("c".into()));
    assert!(matches!(otra, Admission::Rejected(RejectReason::QueueFull)));
    assert_eq!(
        en_curso.snapshot_with_failure(),
        (ResourceState::Loading, None)
    );
}

#[test]
fn una_sesion_cerrada_rechaza_y_se_distingue() {
    let banco = Banco::simulado(1);
    let sesion = banco.executor.open_session();
    sesion.close(Duration::ZERO);
    let r = banco.recurso();
    let admision = r.load_cancellable_in(&sesion, plazo(HORA), |_| Ok("a".into()));
    assert!(matches!(
        admision,
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
    assert_eq!(
        r.failure(),
        Some(TaskFailure::Rejected(RejectReason::ShuttingDown))
    );
    assert_eq!(banco.registrados(), 0);
}

#[test]
fn una_sesion_que_se_cierra_durante_la_admision_rechaza_y_se_ve() {
    for con_reset in [false, true] {
        let banco = Banco::simulado(1);
        let sesion = banco.executor.open_session();
        let r = banco.con_valor("viejo");
        let puerta = banco.pausar(PausePoint::AfterRegister);
        let admision = thread::scope(|s| {
            let hilo = s.spawn(|| r.load_cancellable_in(&sesion, plazo(HORA), |_| Ok("a".into())));
            puerta.wait_reached();
            sesion.close(Duration::ZERO);
            if con_reset {
                r.reset();
            }
            test_support::clear();
            puerta.release();
            hilo.join().unwrap()
        });
        assert!(matches!(
            admision,
            Admission::Rejected(RejectReason::ShuttingDown)
        ));
        let esperado = Some(TaskFailure::Rejected(RejectReason::ShuttingDown));
        if con_reset {
            // El intento es anterior al reset: no opina sobre lo que siguió.
            assert_eq!(r.snapshot(), ResourceState::Idle);
        } else {
            assert_eq!(r.snapshot_with_failure(), (listo("viejo"), esperado));
        }
        assert_eq!(banco.registrados(), 0);
    }
}

#[test]
fn un_error_de_negocio_no_es_un_fallo_de_ejecucion() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(HORA), |_| Err("credenciales incorrectas".into()));
    hasta("termina", || h.is_finished());
    assert_eq!(
        r.snapshot_with_failure(),
        (
            ResourceState::Failed("credenciales incorrectas".into()),
            None
        )
    );
    assert_eq!(h.outcome(), Some(TaskOutcome::Failed));
}

#[test]
fn una_carga_nueva_y_su_exito_limpian_la_causa() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, sin_plazo(), |_| panic!("sintético"));
    hasta("falla", || h.is_finished() && r.failure().is_some());
    hasta("se libera", || banco.executor.counters().executing == 0);
    let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    assert_eq!(r.snapshot_with_failure(), (ResourceState::Loading, None));
    drop(abrir);
    hasta("termina", || h.is_finished());
    coherente(&r, &h);
}

#[test]
fn cancelar_una_recarga_no_resucita_la_causa_anterior() {
    // Las dos veces se restaura el mismo `Arc`: distingue la versión.
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    banco.vencer();
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
    drop(abrir);
    hasta("se libera", || h.is_finished() && r.start());
    assert!(r.cancel());
    assert_eq!(r.snapshot_with_failure(), (listo("viejo"), None));
}

#[test]
fn escribir_el_estado_a_mano_invalida_la_causa() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let (_h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    banco.vencer();
    assert!(r.state().set(listo("a mano")));
    assert_eq!(r.snapshot_with_failure(), (listo("a mano"), None));
}

#[test]
fn estado_y_causa_se_leen_siempre_del_mismo_instante() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let fin = AtomicBool::new(false);
    thread::scope(|s| {
        let lector = s.spawn(|| {
            let mut leidas = 0;
            let mut fallo_visto = false;
            while !fin.load(SeqCst) {
                match r.snapshot_with_failure() {
                    (ResourceState::Loading, None) => {}
                    // Solo antes del primer vencimiento el valor no lleva causa.
                    (ResourceState::Ready(_), None) => assert!(!fallo_visto),
                    (ResourceState::Ready(_), Some(TaskFailure::TimedOut)) => fallo_visto = true,
                    otro => panic!("par incoherente: {otro:?}"),
                }
                leidas += 1;
            }
            leidas
        });
        for _ in 0..200 {
            let (h, abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
            banco.vencer();
            drop(abrir);
            hasta("se libera", || {
                h.is_finished() && banco.executor.counters().executing == 0
            });
        }
        fin.store(true, SeqCst);
        assert!(lector.join().unwrap() > 0);
    });
}

#[test]
fn entre_dos_rechazos_seguidos_no_hay_un_instante_sin_causa() {
    let banco = Banco::simulado(1);
    let sesion = banco.executor.open_session();
    sesion.close(Duration::ZERO);
    let r = banco.recurso();
    let rechazar = || {
        let admision = r.load_cancellable_in(&sesion, sin_plazo(), |_| Ok("a".into()));
        assert!(matches!(admision, Admission::Rejected(_)));
    };
    rechazar();
    let fin = AtomicBool::new(false);
    thread::scope(|s| {
        let lector = s.spawn(|| {
            while !fin.load(SeqCst) {
                assert!(r.failure().is_some());
            }
        });
        (0..2_000).for_each(|_| rechazar());
        fin.store(true, SeqCst);
        lector.join().unwrap();
    });
}

// ───────────────────────── datos sensibles ─────────────────────────

fn diagnosticos(r: &Texto, h: &TaskHandle) -> String {
    format!(
        "{:?} {:#?} {:?} {h:?} {r:?} {r:#?} {:?}",
        h.outcome(),
        h.outcome(),
        h.report(),
        r.failure()
    )
}

#[test]
fn un_panico_sensible_no_deja_su_texto() {
    let banco = Banco::real(1);
    for con_formato in [true, false] {
        let r = banco.recurso();
        r.state().mark_sensitive();
        let h = banco.cargar(&r, sin_plazo(), move |_| {
            if con_formato {
                panic!("{MARCA} {}", 1)
            }
            panic!("QA_SECRET_ACCOUNT_A")
        });
        hasta("termina", || h.is_finished());
        assert_eq!(
            h.outcome(),
            Some(TaskOutcome::Panicked(crate::state::TaskPanic {
                message: None
            }))
        );
        assert_eq!(r.failure(), Some(TaskFailure::Panicked), "la categoría sí");
        let texto = diagnosticos(&r, &h);
        assert!(!texto.contains(MARCA), "{texto}");
    }
}

#[test]
fn un_panico_no_sensible_conserva_su_texto() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, sin_plazo(), |_| panic!("índice fuera de rango"));
    hasta("termina", || h.is_finished());
    assert!(format!("{:?}", h.outcome()).contains("índice fuera de rango"));
    assert_eq!(format!("{:?}", r.failure()), "Some(Panicked)");
}

/// Valor cuyo destructor entra en pánico con un texto privado.
#[derive(Clone)]
struct Indiscreto(Arc<AtomicBool>);
impl PartialEq for Indiscreto {
    fn eq(&self, otro: &Self) -> bool {
        Arc::ptr_eq(&self.0, &otro.0)
    }
}
impl Drop for Indiscreto {
    fn drop(&mut self) {
        if self.0.swap(false, SeqCst) {
            panic!("{MARCA}");
        }
    }
}

#[test]
fn un_panico_al_descartar_el_resultado_tampoco_lo_deja() {
    let banco = Banco::real(1);
    for sensible in [true, false] {
        let r = Resource::<Indiscreto, String>::new_in(Arc::clone(&banco.hub));
        if sensible {
            r.state().mark_sensitive();
        }
        let puerta = banco.pausar(PausePoint::PublishAfterLatchCheck);
        let armado = Arc::new(AtomicBool::new(true));
        let h = admitida(
            r.load_cancellable_in(&banco.session, sin_plazo(), move |_| Ok(Indiscreto(armado))),
        );
        // El resultado se descarta sin que la tarea tenga todavía outcome.
        puerta.wait_reached();
        h.record_for_test().mark_scope_dismounted();
        test_support::clear();
        puerta.release();
        hasta("termina", || h.is_finished() && !r.is_loading());
        let texto = format!("{:?}", h.outcome());
        assert!(texto.contains("Panicked"), "{texto}");
        assert_eq!(texto.contains(MARCA), !sensible, "{texto}");
        assert_eq!(r.failure(), Some(TaskFailure::Panicked));
    }
}

#[test]
fn si_no_se_puede_consultar_la_marca_se_omite_el_texto() {
    struct Dueno;
    impl SlotOwner for Dueno {
        fn retire_record(&self, _: &TaskRecord, _: Interrupted) -> bool {
            false
        }
        fn is_active(&self, _: &TaskRecord) -> bool {
            true
        }
        fn finish_record(&self, _: &TaskRecord) {}
        fn is_sensitive(&self) -> bool {
            false
        }
    }
    let tarea = registro(Instant::now(), HORA);
    let dueno: Arc<dyn SlotOwner> = Arc::new(Dueno);
    tarea.set_owner(Arc::downgrade(&dueno));
    assert!(format!("{:?}", tarea.panicked(Box::new(MARCA))).contains(MARCA));
    drop(dueno);
    assert!(!format!("{:?}", tarea.panicked(Box::new(MARCA))).contains(MARCA));
}

#[test]
fn vencer_o_rechazar_un_recurso_sensible_no_expone_nada() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor(MARCA);
    r.state().mark_sensitive();
    let (h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok(MARCA));
    banco.vencer();
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
    assert!(!diagnosticos(&r, &h).contains(MARCA));
    let sesion = banco.executor.open_session();
    sesion.close(Duration::ZERO);
    let secreto = MARCA.to_owned();
    let admision = r.load_cancellable_in(&sesion, sin_plazo(), move |_| Ok(secreto));
    assert!(!format!("{admision:?} {:?} {r:?}", r.failure()).contains(MARCA));
}

// ───────────────────────── creación, pánico, cierre y memoria ─────────────────────────

#[test]
fn si_el_hilo_no_se_puede_crear_se_rechaza_y_despues_se_recupera() {
    let banco = Banco::real(1);
    banco.executor.fail_helpers(true);
    let r = banco.con_valor("viejo");
    for _ in 0..2 {
        let admision = banco.intentar(&r, plazo(HORA), |_| Ok("a".into()));
        assert!(matches!(
            admision,
            Admission::Rejected(RejectReason::ExecutorUnavailable)
        ));
        assert_eq!(
            r.snapshot_with_failure(),
            (
                listo("viejo"),
                Some(TaskFailure::Rejected(RejectReason::ExecutorUnavailable))
            )
        );
        assert_eq!(banco.executor.counters().queued, 0, "sin reserva");
        assert_eq!(banco.executor.helper_threads(), 0);
    }
    let h = banco.cargar(&r, sin_plazo(), |_| Ok("a".into()));
    hasta("sin plazo no hace falta", || h.is_finished());
    coherente(&r, &h);
    banco.executor.fail_helpers(false);
    let otro = banco.recurso();
    let (_h, _abrir) = banco.bloqueada(&otro, plazo(CORTO), Ok("a"));
    hasta("vuelve a vencer", || {
        otro.failure() == Some(TaskFailure::TimedOut)
    });
}

#[test]
fn varios_hilos_que_admiten_a_la_vez_crean_un_solo_temporizador() {
    let banco = Banco::real(1);
    let recursos: Vec<_> = (0..8).map(|_| banco.recurso()).collect();
    let acciones = recursos
        .iter()
        .map(|r| {
            let banco = &banco;
            Box::new(move || {
                banco.cargar(r, plazo(HORA), |_| Ok("a".into()));
            }) as Box<dyn FnOnce() + Send + '_>
        })
        .collect();
    a_la_vez(acciones);
    assert_eq!(banco.executor.helper_threads(), 1);
    hasta("terminan", || recursos.iter().all(|r| !r.is_loading()));
}

#[test]
fn un_panico_interno_no_pierde_plazos() {
    let banco = Banco::real(2);
    let r = banco.recurso();
    let (_h, _abrir) = banco.bloqueada(&r, plazo(Duration::from_millis(60)), Ok("a"));
    banco.executor.timer().inject_panics(2);
    hasta("vence igual", || r.failure() == Some(TaskFailure::TimedOut));
    assert!(!banco.executor.timer().is_broken());
    assert_eq!(banco.executor.helper_threads(), 1, "es el mismo hilo");
}

#[test]
fn un_temporizador_roto_vence_lo_pendiente_y_rechaza_lo_nuevo() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let (h, _abrir) = banco.bloqueada(&r, plazo(HORA), Ok("a"));
    banco.executor.timer().inject_panics(usize::MAX);
    hasta("no queda colgado", || {
        r.failure() == Some(TaskFailure::TimedOut)
    });
    assert_eq!(h.outcome(), vencida());
    assert!(banco.executor.timer().is_broken());
    let otro = banco.recurso();
    let admision = banco.intentar(&otro, plazo(HORA), |_| Ok("a".into()));
    assert!(matches!(
        admision,
        Admission::Rejected(RejectReason::ExecutorUnavailable)
    ));
    // Una admitida justo antes de romperse vence al registrarse.
    let tarea = registro(Instant::now(), HORA);
    banco.executor.timer().arm(&tarea);
    assert!(tarea.is_finished());
}

#[test]
fn cerrar_mientras_arranca_no_deja_un_hilo_ni_lo_revive() {
    let temporizador = DeadlineTimer::new();
    let mut hilo = None;
    let resultado = temporizador.ensure_running(|| {
        temporizador.close();
        let t = Arc::clone(&temporizador);
        hilo = Some(thread::spawn(move || t.run(drop)));
        Ok::<(), ()>(())
    });
    assert_eq!(resultado, Ok(()));
    hilo.unwrap().join().unwrap();
    assert_eq!(temporizador.lock().phase, Phase::Closed);
    // Registrar después del cierre no guarda nada.
    let tarea = registro(Instant::now(), HORA);
    temporizador.arm(&tarea);
    assert_eq!(temporizador.armed(), 0);
}

#[test]
fn cerrar_con_plazos_pendientes_cancela_y_termina_los_hilos() {
    let banco = Banco::real(1);
    let ocupados = banco.ocupar(1);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(HORA), |_| Ok("a".into()));
    drop(ocupados);
    let informe = banco.executor.shutdown(TOPE);
    assert_eq!(informe.still_running, 0);
    assert!(h.is_finished());
    assert_eq!(banco.registrados(), 0);
    assert_eq!(banco.executor.helper_threads(), 0);
    let admision = banco.intentar(&r, plazo(HORA), |_| Ok("a".into()));
    assert!(matches!(
        admision,
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
}

#[test]
fn el_cierre_no_espera_mas_que_su_plazo_a_una_vencida_bloqueada() {
    let banco = Banco::real(1);
    let r = banco.recurso();
    let (h, abrir) = banco.bloqueada(&r, plazo(CORTO), Ok("a"));
    hasta("vence", || h.outcome() == vencida());
    let informe = banco.executor.shutdown(Duration::from_millis(30));
    assert_eq!(informe.still_running, 1, "sigue viva y se informa");
    assert_eq!(informe.cancelled, 0, "ya tenía resultado");
    drop(abrir);
}

#[test]
fn cien_generaciones_no_dejan_hilos_registros_ni_valores() {
    let vivos = Arc::new(());
    for i in 0..100 {
        let banco = Banco::real(2);
        let r = Resource::<Arc<()>, String>::new_in(Arc::clone(&banco.hub));
        let captura = Arc::clone(&vivos);
        let (abrir, compuerta) = mpsc::channel::<()>();
        let opciones = plazo(if i % 2 == 0 {
            Duration::from_millis(1)
        } else {
            HORA
        });
        let h = admitida(r.load_cancellable_in(&banco.session, opciones, move |_| {
            let _ = compuerta.recv();
            Ok(captura)
        }));
        if i % 2 == 0 {
            hasta("vence", || h.outcome() == vencida());
        }
        drop(abrir);
        hasta("retorna", || h.is_finished());
        let nucleo = Arc::downgrade(&r.share_internal());
        drop(r);
        let _ = banco.executor.shutdown(TOPE);
        assert!(
            nucleo.upgrade().is_none(),
            "vuelta {i}: algo retiene el recurso"
        );
    }
    assert_eq!(Arc::strong_count(&vivos), 1);
}

#[test]
fn soltar_el_recurso_a_la_vez_que_vence_no_destruye_nada_en_el_temporizador() {
    #[derive(Clone)]
    struct Valor(Arc<Mutex<Vec<String>>>);
    impl PartialEq for Valor {
        fn eq(&self, otro: &Self) -> bool {
            Arc::ptr_eq(&self.0, &otro.0)
        }
    }
    impl Drop for Valor {
        fn drop(&mut self) {
            let hilo = thread::current().name().unwrap_or("prueba").to_owned();
            self.0.lock().unwrap().push(hilo);
        }
    }
    let banco = Banco::real(2);
    let hilos = Arc::new(Mutex::new(Vec::new()));
    for _ in 0..VUELTAS {
        let r = Resource::<Valor, String>::new_in(Arc::clone(&banco.hub));
        assert!(r.start() && r.resolve(Valor(Arc::clone(&hilos))));
        let capturado = Valor(Arc::clone(&hilos));
        let h = admitida(r.load_cancellable_in(
            &banco.session,
            plazo(Duration::from_micros(300)),
            move |_| Ok(capturado),
        ));
        thread::sleep(Duration::from_micros(250));
        drop(r);
        hasta("termina", || h.is_finished());
    }
    banco.exigir_vacio();
    let hilos = hilos.lock().unwrap();
    assert!(hilos.iter().all(|h| h != "nui-plazos"), "{hilos:?}");
}
