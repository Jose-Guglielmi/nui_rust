//! Pruebas del cierre acotado de sesiones y del ejecutor (TAREA 014-B3.1).
//!
//! La prueba de que un cierre no espera es de **orden**, no de tiempo: el cierre
//! corre en otro hilo y tiene que retornar antes de que la prueba suelte lo que
//! está reteniendo. Los tiempos se imprimen (`MEDIDA`) y no deciden nada, salvo
//! donde se dice. Las esperas son por condición observable, con tope.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Barrier, mpsc};

use super::test_support::{self, PauseGate, PausePoint};
use super::*;
use crate::state::resource::{CancelToken, Resource, ResourceState};
use crate::state::runtime::{ReactiveHub, StateRuntime};
use crate::state::task::Interrupted;

mod carreras;
mod estres;
mod limpieza;
mod presupuesto;
mod reproduccion;
mod sin_espera;

const TOPE: Duration = Duration::from_secs(10);
/// Lo que se espera a un cierre antes de darlo por bloqueado y soltar lo retenido.
const BLOQUEO: Duration = Duration::from_millis(1500);
const CERO: Duration = Duration::ZERO;

type Texto = Resource<String, String>;

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn listo(texto: &str) -> ResourceState<String, String> {
    ResourceState::Ready(texto.to_owned())
}

fn cerrada() -> Option<TaskOutcome> {
    Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
        CancelReason::Shutdown,
    )))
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

/// Pool propio, en serie con las demás pruebas que crean pools. Al soltarse
/// comprueba que no queda nada vivo ni pendiente.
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
        reset_default_executor_for_tests();
        let executor = test_executor(PoolConfig {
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

    fn nuevo(workers: usize) -> Self {
        Self::crear(workers, 16)
    }

    /// Con el reloj simulado: los plazos solo vencen con [`Self::vencer`].
    fn simulado(workers: usize) -> Self {
        let banco = Self::nuevo(workers);
        banco.executor.timer().set_manual();
        banco
    }

    /// Recurso con un valor anterior publicado.
    fn con_valor(&self, valor: &str) -> Texto {
        let recurso = Texto::new_in(Arc::clone(&self.hub));
        assert!(recurso.start() && recurso.resolve(valor.to_owned()));
        recurso
    }

    fn cargar_en(
        &self,
        sesion: &SessionHandle,
        recurso: &Texto,
        tarea: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> TaskHandle {
        admitida(recurso.load_cancellable_in(sesion, TaskOptions::default(), tarea))
    }

    fn cargar(
        &self,
        recurso: &Texto,
        tarea: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> TaskHandle {
        self.cargar_en(&self.session, recurso, tarea)
    }

    /// Tarea que ignora la cancelación y retorna `resultado` al abrirse la compuerta
    /// (o soltarse). Vuelve con la tarea ya corriendo.
    fn bloqueada(&self, recurso: &Texto, resultado: &str) -> (TaskHandle, mpsc::Sender<()>) {
        self.bloqueada_en(&self.session, recurso, resultado)
    }

    fn bloqueada_en(
        &self,
        sesion: &SessionHandle,
        recurso: &Texto,
        resultado: &str,
    ) -> (TaskHandle, mpsc::Sender<()>) {
        self.bloqueada_con(sesion, recurso, resultado, TaskOptions::default())
    }

    fn bloqueada_con(
        &self,
        sesion: &SessionHandle,
        recurso: &Texto,
        resultado: &str,
        opciones: TaskOptions,
    ) -> (TaskHandle, mpsc::Sender<()>) {
        let (arranco, espera) = mpsc::channel();
        let (abrir, compuerta) = mpsc::channel::<()>();
        let resultado = resultado.to_owned();
        let handle = admitida(recurso.load_cancellable_in(sesion, opciones, move |_| {
            let _ = arranco.send(());
            let _ = compuerta.recv();
            Ok(resultado)
        }));
        espera.recv_timeout(TOPE).expect("la tarea arranca");
        (handle, abrir)
    }

    /// Ocupa `n` workers en una sesión aparte.
    fn ocupar(&self, n: usize) -> Vec<(Texto, TaskHandle, mpsc::Sender<()>)> {
        let sesion = self.executor.open_session();
        (0..n)
            .map(|_| {
                let recurso = self.con_valor("ocupa");
                let (handle, abrir) = self.bloqueada_en(&sesion, &recurso, "ocupa");
                (recurso, handle, abrir)
            })
            .collect()
    }

    fn pausar(&self, punto: PausePoint) -> Arc<PauseGate> {
        let puerta = PauseGate::new();
        test_support::install(punto, Arc::clone(&puerta));
        puerta
    }

    fn drenar(&self) {
        for _ in 0..32 {
            if !self.runtime.drain() && !self.runtime.has_pending() {
                return;
            }
        }
        panic!("el drenaje no se estabilizó");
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
            assert_eq!(self.executor.counters().live_workers, 0, "quedaron workers");
            assert_eq!(self.executor.helper_threads(), 0, "quedaron hilos");
            assert_eq!(self.executor.trash(), 0, "quedó basura");
        }
    }
}

/// Otro hilo está dentro de un `update` del estado del recurso, así que tiene su
/// `L_write`. Lo suelta con [`Self::soltar`], al cumplirse `solo` o al destruirse.
struct Retenido {
    orden: Option<mpsc::Sender<()>>,
    suelto: Arc<AtomicBool>,
    hilo: Option<thread::JoinHandle<()>>,
}

impl Retenido {
    fn con(recurso: &Texto, solo: Duration) -> Self {
        let (entro, espera) = mpsc::channel();
        let (orden, ordenes) = mpsc::channel::<()>();
        let suelto = Arc::new(AtomicBool::new(false));
        let hilo = {
            let (senal, suelto) = (recurso.state().clone(), Arc::clone(&suelto));
            thread::spawn(move || {
                let _ = senal.update(|_| {
                    let _ = entro.send(());
                    let _ = ordenes.recv_timeout(solo);
                    suelto.store(true, SeqCst);
                });
            })
        };
        espera.recv_timeout(TOPE).expect("retiene el recurso");
        Self {
            orden: Some(orden),
            suelto,
            hilo: Some(hilo),
        }
    }

    fn nuevo(recurso: &Texto) -> Self {
        Self::con(recurso, Duration::from_secs(60))
    }

    fn esta_suelto(&self) -> bool {
        self.suelto.load(SeqCst)
    }

    fn soltar(&mut self) {
        drop(self.orden.take());
        if let Some(hilo) = self.hilo.take() {
            hilo.join().expect("el hilo que retenía termina");
        }
    }
}

impl Drop for Retenido {
    fn drop(&mut self) {
        self.soltar();
    }
}

/// Lo que se supo de un cierre.
struct Medida<R> {
    /// Retornó antes de que la prueba soltara nada.
    antes: bool,
    tardo: Duration,
    valor: R,
}

/// Corre `cerrar` en otro hilo. Solo si no retorna en [`BLOQUEO`] llama a `soltar`, para
/// que la prueba falle en lugar de colgarse.
fn medir<R: Send>(
    caso: &str,
    cerrar: impl FnOnce() -> R + Send,
    soltar: impl FnOnce(),
) -> Medida<R> {
    thread::scope(|s| {
        let (avisar, aviso) = mpsc::channel();
        let hilo = s.spawn(move || {
            let inicio = Instant::now();
            let valor = cerrar();
            let tardo = inicio.elapsed();
            let _ = avisar.send(());
            (valor, tardo)
        });
        let antes = aviso.recv_timeout(BLOQUEO).is_ok();
        if !antes {
            soltar();
        }
        let (valor, tardo) = hilo.join().expect("el cierre no entra en pánico");
        eprintln!("MEDIDA\t{caso}\t{}\t{antes}", tardo.as_micros());
        Medida {
            antes,
            tardo,
            valor,
        }
    })
}
