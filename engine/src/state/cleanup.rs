//! Lo que no debe hacer el hilo que cierra algo: destruir valores de la aplicación, que
//! pueden tardar o entrar en pánico, y esperar a que se suelte un recurso.
//!
//! No depende del ejecutor: sirve a los [`Resource`](super::Resource) que nunca cargaron
//! nada con él, y después de apagarlo. Son dos colas aparte:
//!
//! * [`publish`]: código del motor, breve. Un solo hilo.
//! * [`destroy`]: valores de la aplicación. Hasta [`DESTROYERS`] hilos, para que un
//!   destructor trabado no detenga al resto.
//!
//! Los hilos se crean cuando hay algo que hacer y terminan tras [`LINGER`] sin trabajo:
//! en reposo no queda ninguno, y no hay sondeo.
//!
//! # Límites
//!
//! Lo publicado está acotado por los recursos retenidos en ese momento. De lo que hay
//! que destruir se guardan hasta [`BACKLOG`] valores; con la cola llena —hay
//! [`DESTROYERS`] destructores trabados y la aplicación sigue descartando— los destruye
//! quien los suelta, como si esto no existiera: la memoria no crece sin límite.

use std::cell::Cell;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::timer::{self, Garbage};

/// Trabajo de una cola. No debe entrar en pánico.
pub(crate) type Job = Box<dyn FnOnce() + Send>;

/// Cuánto espera un hilo sin trabajo antes de terminar.
const LINGER: Duration = Duration::from_secs(2);

/// Destructores que pueden estar trabados a la vez sin detener la limpieza.
const DESTROYERS: usize = 2;

/// Valores a la espera de destruirse.
const BACKLOG: usize = 4096;

static PUBLISHER: Lane = Lane::new("nui-recursos", 1, usize::MAX);
static DESTROYER: Lane = Lane::new("nui-descarte", DESTROYERS, BACKLOG);

/// Corre `job`, que solo ejecuta código del motor, en otro hilo. Lo que suelte de la
/// aplicación pasa a [`destroy`].
pub(crate) fn publish(job: Job) {
    PUBLISHER.run(Box::new(move || destroy(timer::collecting(job))));
}

/// Destruye `garbage` en otro hilo.
pub(crate) fn destroy(garbage: Vec<Garbage>) {
    for item in garbage {
        DESTROYER.run(Box::new(move || timer::destroy(vec![item])));
    }
}

/// Espera hasta `limit` a que no quede nada por destruir. Es para el final de la
/// aplicación: el proceso puede terminar enseguida.
pub(crate) fn settle(limit: Duration) {
    DESTROYER.settle(limit);
}

#[derive(Default)]
struct LaneState {
    jobs: VecDeque<Job>,
    threads: usize,
    /// Esperan trabajo. Uno ya avisado cuenta hasta que despierta, igual que su trabajo.
    idle: usize,
}

struct Lane {
    name: &'static str,
    max_threads: usize,
    backlog: usize,
    state: Mutex<LaneState>,
    /// Hay trabajo.
    work: Condvar,
    /// Un hilo se quedó sin trabajo.
    quiet: Condvar,
}

impl Lane {
    const fn new(name: &'static str, max_threads: usize, backlog: usize) -> Self {
        Self {
            name,
            max_threads,
            backlog,
            state: Mutex::new(LaneState {
                jobs: VecDeque::new(),
                threads: 0,
                idle: 0,
            }),
            work: Condvar::new(),
            quiet: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LaneState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&'static self, job: Job) {
        let mut state = self.lock();
        if state.jobs.len() >= self.backlog {
            drop(state);
            job();
            return;
        }
        state.jobs.push_back(job);
        if state.jobs.len() <= state.idle {
            self.work.notify_one();
            return;
        }
        if state.threads == self.max_threads {
            return;
        }
        state.threads += 1;
        drop(state);
        let spawned = thread::Builder::new()
            .name(self.name.to_owned())
            .spawn(move || self.serve());
        if spawned.is_err() {
            let mut state = self.lock();
            state.threads -= 1;
            // Si no hay ningún hilo que lo haga, lo hace este.
            let orphans = match state.threads {
                0 => std::mem::take(&mut state.jobs),
                _ => VecDeque::new(),
            };
            drop(state);
            orphans.into_iter().for_each(|job| job());
        }
    }

    fn serve(&self) {
        let mut state = self.lock();
        loop {
            while let Some(job) = state.jobs.pop_front() {
                drop(state);
                job();
                state = self.lock();
            }
            state.idle += 1;
            self.quiet.notify_all();
            (state, _) = self
                .work
                .wait_timeout_while(state, LINGER, |state| state.jobs.is_empty())
                .unwrap_or_else(PoisonError::into_inner);
            state.idle -= 1;
            if state.jobs.is_empty() {
                state.threads -= 1;
                self.quiet.notify_all();
                return;
            }
        }
    }

    fn settle(&self, limit: Duration) {
        let start = Instant::now();
        let mut state = self.lock();
        while !state.jobs.is_empty() || state.idle < state.threads {
            let remaining = limit.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return;
            }
            (state, _) = self
                .quiet
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

thread_local! {
    /// Marcas de [`UiThread`] vivas en este hilo.
    static UI_THREAD: Cell<usize> = const { Cell::new(0) };
}

/// Marca el hilo de la interfaz mientras corre el bucle de la aplicación: lo que un
/// `Resource` deje de usar en él se destruye en otro ([`timer::discard`]).
pub struct UiThread(PhantomData<*const ()>);

impl UiThread {
    pub(crate) fn enter() -> Self {
        UI_THREAD.with(|depth| depth.set(depth.get() + 1));
        Self(PhantomData)
    }
}

impl Drop for UiThread {
    fn drop(&mut self) {
        let _ = UI_THREAD.try_with(|depth| depth.set(depth.get() - 1));
    }
}

/// ¿Este hilo es el de la interfaz, con el bucle de la aplicación corriendo?
pub(crate) fn on_ui_thread() -> bool {
    UI_THREAD.try_with(Cell::get).unwrap_or(0) > 0
}

/// (tests) Hilos vivos de cada cola: publicar y destruir.
#[cfg(test)]
pub(crate) fn threads() -> (usize, usize) {
    (PUBLISHER.lock().threads, DESTROYER.lock().threads)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, mpsc};
    use std::thread::ThreadId;

    use super::*;

    const TOPE: Duration = Duration::from_secs(10);

    fn cola(hilos: usize, pendientes: usize) -> &'static Lane {
        Box::leak(Box::new(Lane::new("nui-prueba", hilos, pendientes)))
    }

    /// Ocupa un hilo de la cola hasta que se suelte lo que devuelve.
    fn ocupar(cola: &'static Lane) -> mpsc::Sender<()> {
        let (entro, espera) = mpsc::channel();
        let (abrir, orden) = mpsc::channel::<()>();
        cola.run(Box::new(move || {
            entro.send(()).unwrap();
            let _ = orden.recv_timeout(TOPE);
        }));
        espera.recv_timeout(TOPE).expect("empezó");
        abrir
    }

    fn quien(cola: &'static Lane) -> ThreadId {
        let (tx, rx) = mpsc::channel();
        cola.run(Box::new(move || {
            let _ = tx.send(thread::current().id());
        }));
        rx.recv_timeout(TOPE).expect("corre")
    }

    #[test]
    fn l01_un_hilo_que_se_reusa_y_en_orden() {
        let cola = cola(1, 64);
        let primero = quien(cola);
        let (tx, rx) = mpsc::channel();
        for n in 0..50 {
            let tx = tx.clone();
            cola.run(Box::new(move || {
                tx.send((n, thread::current().id())).unwrap()
            }));
        }
        drop(tx);
        let hechos: Vec<_> = rx.iter().collect();
        assert_eq!(hechos, (0..50).map(|n| (n, primero)).collect::<Vec<_>>());
        assert_eq!(cola.lock().threads, 1);
    }

    /// Sin trabajo no queda ningún hilo, y después vuelve a haberlo.
    #[test]
    fn l02_en_reposo_no_quedan_hilos() {
        let cola = cola(2, 64);
        let primero = quien(cola);
        let limite = Instant::now() + LINGER + TOPE;
        while cola.lock().threads > 0 {
            assert!(Instant::now() < limite);
            thread::sleep(Duration::from_millis(20));
        }
        assert_ne!(quien(cola), primero);
    }

    #[test]
    fn l03_uno_trabado_no_detiene_a_los_demas_y_nunca_hay_hilos_de_mas() {
        let cola = cola(2, usize::MAX);
        let abrir = ocupar(cola);
        let hechos = Arc::new(AtomicUsize::new(0));
        for _ in 0..1000 {
            let hechos = Arc::clone(&hechos);
            cola.run(Box::new(move || {
                hechos.fetch_add(1, SeqCst);
            }));
            assert!(cola.lock().threads <= 2);
        }
        let limite = Instant::now() + TOPE;
        while hechos.load(SeqCst) < 1000 {
            assert!(Instant::now() < limite);
            thread::yield_now();
        }
        drop(abrir);
        cola.settle(TOPE);
        let estado = cola.lock();
        assert_eq!(estado.idle, estado.threads);
    }

    /// Con todo trabado y la cola llena, lo hace quien lo pide: no crece sin límite.
    #[test]
    fn l04_con_la_cola_llena_lo_hace_quien_lo_pide() {
        let cola = cola(1, 3);
        let abrir = ocupar(cola);
        let hechos = Arc::new(AtomicUsize::new(0));
        for n in 0..5 {
            let de_la_cola = Arc::clone(&hechos);
            cola.run(Box::new(move || {
                de_la_cola.fetch_add(1, SeqCst);
            }));
            assert_eq!(hechos.load(SeqCst), (n + 1_usize).saturating_sub(3));
        }
        assert_eq!(cola.lock().jobs.len(), 3);
        drop(abrir);
        cola.settle(TOPE);
        assert_eq!(hechos.load(SeqCst), 5);
    }

    #[test]
    fn l05_esperar_el_final_tiene_tope() {
        let cola = cola(1, 8);
        cola.settle(TOPE);
        let abrir = ocupar(cola);
        let inicio = Instant::now();
        cola.settle(Duration::from_millis(30));
        assert!(inicio.elapsed() >= Duration::from_millis(30));
        assert!(inicio.elapsed() < TOPE);
        drop(abrir);
        cola.settle(TOPE);
        assert!(cola.lock().jobs.is_empty());
    }

    #[test]
    fn l06_la_marca_del_hilo_de_interfaz_se_anida_y_es_del_hilo() {
        assert!(!on_ui_thread());
        let fuera = UiThread::enter();
        {
            let _dentro = UiThread::enter();
            assert!(on_ui_thread());
            assert!(!thread::spawn(on_ui_thread).join().unwrap());
        }
        assert!(on_ui_thread());
        drop(fuera);
        assert!(!on_ui_thread());
    }
}
