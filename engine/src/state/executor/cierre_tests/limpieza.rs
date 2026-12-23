//! Destructores y callbacks de la aplicación durante un cierre (§13).
//!
//! Garantía del motor: lo que capturaba una tarea en cola se destruye fuera del hilo
//! que cierra y fuera de los locks internos. Obligación de la aplicación: que sus
//! destructores y su `set_wake` terminen.

use super::*;
use crate::state::signal::Signal;

/// Ejecuta `f` al destruirse, con el hilo en el que ocurre.
struct AlSoltar<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> AlSoltar<F> {
    fn nuevo(f: F) -> Self {
        Self(Some(f))
    }
}

impl<F: FnOnce()> Drop for AlSoltar<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Un worker ocupado y una tarea en cola que captura algo con `al_soltar`.
struct ConDestructor {
    ocupado: Vec<(Texto, TaskHandle, mpsc::Sender<()>)>,
    r: Texto,
    tarea: TaskHandle,
    /// Hilo en el que corrió el destructor.
    donde: mpsc::Receiver<ThreadId>,
    banco: Banco,
}

fn con_destructor(al_soltar: impl FnOnce(&Banco) -> Box<dyn FnOnce() + Send>) -> ConDestructor {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let accion = al_soltar(&banco);
    let (avisar, donde) = mpsc::channel();
    let captura = AlSoltar::nuevo(move || {
        let _aviso = AlSoltar::nuevo(move || {
            let _ = avisar.send(thread::current().id());
        });
        accion();
    });
    let tarea = banco.cargar(&r, move |_| {
        let _ = &captura;
        panic!("no debe correr")
    });
    ConDestructor {
        ocupado,
        r,
        tarea,
        donde,
        banco,
    }
}

impl ConDestructor {
    /// Cierra con `plazo` y comprueba lo que vale para cualquier destructor.
    fn cerrar(&self, plazo: Duration) -> ShutdownReport {
        let informe = self.banco.session.close(plazo);
        assert_eq!((informe.cancelled, informe.still_running), (1, 0));
        assert_eq!(informe.finished_in_time, 1, "no corre: ya terminó");
        assert_eq!(self.r.snapshot(), listo("viejo"));
        assert_eq!(self.tarea.outcome(), cerrada());
        informe
    }

    fn fin(self) {
        let donde = self.donde.recv_timeout(TOPE).expect("se destruye");
        assert_ne!(donde, thread::current().id(), "no en el hilo que cierra");
        drop(self.ocupado);
        self.banco.exigir_vacio();
    }
}

#[test]
fn d01_destructor_rapido() {
    let caso = con_destructor(|_| Box::new(|| ()));
    let informe = caso.cerrar(TOPE);
    assert_eq!(informe.pending_cleanup, 0, "terminó dentro del plazo");
    assert_eq!(caso.banco.executor.counters().queued, 0);
    caso.fin();
}

#[test]
fn d02_destructor_de_100_ms() {
    let caso = con_destructor(|_| Box::new(|| thread::sleep(ms(100))));
    let informe = caso.cerrar(CERO);
    assert_eq!(informe.pending_cleanup, 1, "no se da por limpiada");
    caso.fin();
    // Con plazo, se lo espera.
    let caso = con_destructor(|_| Box::new(|| thread::sleep(ms(100))));
    let informe = caso.cerrar(TOPE);
    assert_eq!(informe.pending_cleanup, 0);
    assert!(informe.elapsed < TOPE);
    caso.fin();
}

#[test]
fn d03_destructor_de_1_s() {
    let caso = con_destructor(|_| Box::new(|| thread::sleep(ms(1000))));
    let informe = caso.cerrar(ms(30));
    assert_eq!(informe.pending_cleanup, 1);
    assert!(informe.elapsed >= ms(30) && informe.elapsed < ms(900));
    caso.fin();
}

#[test]
fn d04_destructor_que_no_retorna() {
    let (abrir, orden) = mpsc::channel::<()>();
    let caso = con_destructor(|_| {
        Box::new(move || {
            let _ = orden.recv();
        })
    });
    assert_eq!(caso.cerrar(ms(10)).pending_cleanup, 1);
    // No retiene nada más: otra sesión abre, limpia, cierra y termina.
    let otra = caso.banco.executor.open_session();
    let r = caso.banco.con_valor("viejo");
    let tarea = caso
        .banco
        .cargar_en(&otra, &r, |_| panic!("no debe correr"));
    let informe = otra.close(ms(500));
    assert_eq!((informe.cancelled, informe.finished_in_time), (1, 1));
    assert_eq!(tarea.outcome(), cerrada());
    // Ni el pool: se apaga y lo informa.
    let apagado = caso.banco.executor.shutdown(CERO);
    assert_eq!(apagado.still_running, 1, "solo la que ocupa el worker");
    drop(abrir);
    caso.fin();
}

#[test]
fn d05_destructor_que_entra_en_panico() {
    let caso = con_destructor(|_| Box::new(|| std::panic::resume_unwind(Box::new("destructor"))));
    assert_eq!(caso.cerrar(TOPE).pending_cleanup, 0);
    let otra = caso.banco.executor.open_session();
    let r = caso.banco.con_valor("viejo");
    let tarea = caso.banco.cargar_en(&otra, &r, |_| Ok("nueva".into()));
    let ConDestructor {
        ocupado,
        donde,
        banco,
        ..
    } = caso;
    donde.recv_timeout(TOPE).expect("se destruye");
    drop(ocupado);
    hasta("el pool sigue sano", || tarea.is_finished());
    assert_eq!(r.snapshot(), listo("nueva"));
    banco.exigir_vacio();
}

#[test]
fn d06_destructor_que_consulta_el_executor() {
    let caso = con_destructor(|banco| {
        let (executor, sesion) = (banco.executor.clone(), banco.session.clone());
        Box::new(move || {
            // Con algún lock interno tomado, cualquiera de estas se trabaría.
            assert!(sesion.is_closed());
            assert_eq!(executor.load().workers, 1);
            let _ = executor.counters();
            assert_eq!(executor.open_session().close(CERO).cancelled, 0);
        })
    });
    assert_eq!(caso.cerrar(TOPE).pending_cleanup, 0);
    caso.fin();
}

#[test]
fn d07_destructor_que_cancela_otra_tarea() {
    let banco = Banco::nuevo(2);
    let (r, otro) = (banco.con_valor("viejo"), banco.con_valor("viejo"));
    let ajena = banco.executor.open_session();
    let (corriendo, _abrir) = banco.bloqueada_en(&ajena, &otro, "tardía");
    let _ocupado = banco.ocupar(1);
    let (tx, rx) = mpsc::channel();
    let cancela = AlSoltar::nuevo({
        let otro = otro.clone();
        move || {
            let _ = tx.send(otro.cancel());
        }
    });
    banco.cargar(&r, move |_| {
        let _ = &cancela;
        panic!("no debe correr")
    });
    assert_eq!(banco.session.close(TOPE).pending_cleanup, 0);
    assert!(rx.recv_timeout(TOPE).unwrap(), "la canceló el destructor");
    assert!(corriendo.outcome().is_some());
    assert_eq!(otro.snapshot(), listo("viejo"));
}

#[test]
fn d08_destructor_que_inicia_otra_operacion() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let (r, otro) = (banco.con_valor("viejo"), banco.con_valor("viejo"));
    let ajena = banco.executor.open_session();
    let (tx, rx) = mpsc::channel();
    let inicia = AlSoltar::nuevo({
        let (otro, cerrada, ajena) = (otro.clone(), banco.session.clone(), ajena.clone());
        move || {
            let opciones = TaskOptions::default();
            let _ = tx.send((
                otro.load_cancellable_in(&cerrada, opciones, |_| Ok("no".into())),
                otro.load_cancellable_in(&ajena, opciones, |_| Ok("nueva".into())),
            ));
        }
    });
    banco.cargar(&r, move |_| {
        let _ = &inicia;
        panic!("no debe correr")
    });
    assert_eq!(banco.session.close(TOPE).cancelled, 1);
    let (en_la_cerrada, en_otra) = rx.recv_timeout(TOPE).unwrap();
    assert!(matches!(
        en_la_cerrada,
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
    let nueva = admitida(en_otra);
    drop(ocupado);
    hasta("corre", || nueva.is_finished());
    assert_eq!(otro.snapshot(), listo("nueva"));
}

/// El hilo de limpieza no se puede crear: lo destruye el primer worker que se libere y
/// el cierre no lo hace en su lugar.
#[test]
fn d09_sin_hilo_de_limpieza() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let (tx, rx) = mpsc::channel();
    let captura = AlSoltar::nuevo(move || {
        let _ = tx.send(thread::current().id());
    });
    banco.executor.fail_helpers(true);
    banco.cargar(&r, move |_| {
        let _ = &captura;
        panic!("no debe correr")
    });
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.pending_cleanup), (1, 1));
    assert!(rx.try_recv().is_err());
    drop(ocupado);
    assert_ne!(rx.recv_timeout(TOPE).unwrap(), thread::current().id());
    banco.exigir_vacio();
    banco.executor.fail_helpers(false);
}

/// Muchos destructores lentos no suman esperas ni piden un hilo cada uno.
#[test]
fn d10_varios_destructores_trabados() {
    let banco = Banco::nuevo(2);
    let ocupado = banco.ocupar(2);
    let recursos: Vec<_> = (0..6).map(|_| banco.con_valor("viejo")).collect();
    let abierta = Arc::new((Mutex::new(false), Condvar::new()));
    for r in &recursos {
        let abierta = Arc::clone(&abierta);
        let captura = AlSoltar::nuevo(move || {
            let (puerta, aviso) = &*abierta;
            let puerta = puerta.lock().unwrap();
            drop(aviso.wait_timeout_while(puerta, TOPE, |abierta| !*abierta));
        });
        banco.cargar(r, move |_| {
            let _ = &captura;
            panic!("no debe correr")
        });
    }
    let informe = banco.session.close(ms(20));
    assert_eq!((informe.cancelled, informe.pending_cleanup), (6, 6));
    assert!(informe.elapsed < ms(500), "un solo plazo");
    // Temporizador, limpieza y, como mucho, publicación.
    assert!(banco.executor.helper_threads() <= 3);
    *abierta.0.lock().unwrap() = true;
    abierta.1.notify_all();
    drop(ocupado);
    banco.exigir_vacio();
}

/// Los valores de la aplicación que estaban en el estado del recurso tampoco se
/// destruyen con el cierre: siguen ahí.
#[test]
fn d11_el_cierre_no_destruye_el_valor_publicado() {
    #[derive(Clone)]
    struct Valor(Arc<AtomicUsize>);
    impl PartialEq for Valor {
        fn eq(&self, otro: &Self) -> bool {
            Arc::ptr_eq(&self.0, &otro.0)
        }
    }
    impl Drop for Valor {
        fn drop(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = Resource::<Valor, String>::new_in(Arc::clone(&banco.hub));
    let soltados = Arc::new(AtomicUsize::new(0));
    assert!(r.start() && r.resolve(Valor(Arc::clone(&soltados))));
    admitida(
        r.load_cancellable_in(&banco.session, TaskOptions::default(), |_| {
            Err("no debe correr".into())
        }),
    );
    let antes = soltados.load(SeqCst);
    assert_eq!(banco.session.close(TOPE).cancelled, 1);
    assert_eq!(soltados.load(SeqCst), antes);
    assert!(matches!(r.snapshot(), ResourceState::Ready(_)));
    drop(ocupado);
}

// ───────────────────────── aviso residual ─────────────────────────

#[test]
fn d12_aviso_residual_bloqueado() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía");
    let (avisa, entro) = mpsc::channel();
    let (seguir, orden) = mpsc::channel::<()>();
    let informe = banco.session.close_detached(Box::new(move |fin| {
        let _ = avisa.send(fin.residual);
        let _ = orden.recv();
    }));
    assert_eq!(informe.still_running, 1);
    drop(abrir);
    assert_eq!(entro.recv_timeout(TOPE).unwrap(), 1);
    // Ocupa el worker que lo llama, no el pool ni otros cierres.
    assert!(tarea.is_finished());
    assert_eq!(banco.executor.load().closed_sessions, 0);
    let otra = banco.executor.open_session();
    let nueva = banco.cargar_en(&otra, &r, |_| Ok("nueva".into()));
    hasta("el otro worker sigue", || nueva.is_finished());
    assert_eq!(otra.close(TOPE).still_running, 0);
    drop(seguir);
}

#[test]
fn d13_aviso_residual_que_entra_en_panico() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (_tarea, abrir) = banco.bloqueada(&r, "tardía");
    let (avisa, entro) = mpsc::channel();
    banco.session.close_detached(Box::new(move |_| {
        let _ = avisa.send(());
        std::panic::resume_unwind(Box::new("del aviso"))
    }));
    drop(abrir);
    entro.recv_timeout(TOPE).unwrap();
    let otra = banco.executor.open_session();
    let nueva = banco.cargar_en(&otra, &r, |_| Ok("nueva".into()));
    hasta("el worker sobrevive", || nueva.is_finished());
    assert_eq!(banco.executor.counters().live_workers, 1);
}

/// El aviso espera a las tareas que corren, no a los destructores de las que no.
#[test]
fn d14_el_aviso_residual_no_espera_destructores() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let (_tarea, abrir) = banco.bloqueada(&r, "tardía");
    let _ocupado = banco.ocupar(1);
    // Con varios, alguno sigue esperando turno cuando el primero traba la limpieza.
    let en_cola: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
    let mut trabados = Vec::new();
    for r in &en_cola {
        let (soltar, orden) = mpsc::channel::<()>();
        let captura = AlSoltar::nuevo(move || {
            let _ = orden.recv();
        });
        banco.cargar(r, move |_| {
            let _ = &captura;
            panic!("no debe correr")
        });
        trabados.push(soltar);
    }
    let (avisa, aviso) = mpsc::channel();
    let informe = banco.session.close_detached(Box::new(move |fin| {
        let _ = avisa.send(fin.residual);
    }));
    assert_eq!((informe.still_running, informe.pending_cleanup), (1, 4));
    drop(abrir);
    assert_eq!(aviso.recv_timeout(TOPE).expect("no los espera"), 1);
    drop(trabados);
}

#[test]
fn d15_sin_tareas_corriendo_no_hay_aviso() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    banco.cargar(&r, |_| panic!("no debe correr"));
    let (avisa, aviso) = mpsc::channel::<()>();
    let informe = banco.session.close_detached(Box::new(move |_| {
        let _ = avisa.send(());
    }));
    assert_eq!((informe.finished_in_time, informe.still_running), (1, 0));
    drop(ocupado);
    banco.exigir_vacio();
    assert!(aviso.recv_timeout(TOPE).is_err(), "se suelta sin llamarse");
    assert_eq!(banco.executor.load().closed_sessions, 0);
}

// ───────────────────────── set_wake ─────────────────────────

/// `set_wake` trabado en el hilo que cierra: incumple su contrato y retiene ese cierre.
/// Lo que garantiza el motor es lo demás: las tareas ya están todas decididas.
#[test]
fn d16_set_wake_bloqueado() {
    let banco = Banco::nuevo(2);
    let recursos = [banco.con_valor("viejo"), banco.con_valor("viejo")];
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| banco.bloqueada(r, "tardía"))
        .collect();
    banco.drenar();
    let (entra, entro) = mpsc::channel();
    let (seguir, orden) = mpsc::channel::<()>();
    let puerta = Mutex::new(Some((entra, orden)));
    banco.runtime.set_wake(Arc::new(move || {
        let puerta = puerta.lock().unwrap().take();
        if let Some((entra, orden)) = puerta {
            let _ = entra.send(());
            let _ = orden.recv();
        }
    }));
    thread::scope(|s| {
        let cierre = s.spawn(|| banco.session.close(CERO));
        entro
            .recv_timeout(TOPE)
            .expect("el cierre despierta a la UI");
        assert!(!cierre.is_finished());
        // Ninguna puede publicar ya, aunque el cierre no haya vuelto.
        let decididas = lock(&banco.executor.pool.state).task_sessions.len();
        assert_eq!(decididas, 2);
        for (tarea, _) in &tareas {
            assert!(!tarea.cancel(), "ya tiene resultado");
        }
        // Otra sesión, en otro hilo, cierra igual.
        assert_eq!(banco.executor.open_session().close(TOPE).cancelled, 0);
        drop(seguir);
        assert_eq!(cierre.join().unwrap().cancelled, 2);
    });
    for r in &recursos {
        assert_eq!(r.snapshot(), listo("viejo"));
    }
}

#[test]
fn d17_set_wake_que_entra_en_panico() {
    let banco = Banco::nuevo(2);
    let recursos = [banco.con_valor("viejo"), banco.con_valor("viejo")];
    let _abrir: Vec<_> = recursos
        .iter()
        .map(|r| banco.bloqueada(r, "tardía"))
        .collect();
    banco.drenar();
    banco.runtime.set_wake(Arc::new(|| {
        std::panic::resume_unwind(Box::new("de set_wake"))
    }));
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (2, 2));
    for r in &recursos {
        assert_eq!(r.snapshot(), listo("viejo"));
    }
}

/// Un callback de una suscripción que cierra la sesión y otro que tarda: el drenaje es
/// del hilo de la interfaz, el cierre desde otro hilo no lo espera.
#[test]
fn d18_callback_de_suscripcion_trabado() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (_tarea, _abrir) = banco.bloqueada(&r, "tardía");
    let otra = Signal::new_in(0, Arc::clone(&banco.hub));
    let (entra, entro) = mpsc::channel();
    let (seguir, orden) = mpsc::channel::<()>();
    let orden = Mutex::new(orden);
    let _suscripcion = otra.subscribe(move |_| {
        let _ = entra.send(());
        let _ = orden.lock().unwrap().recv();
    });
    otra.set(1);
    thread::scope(|s| {
        let runtime = &banco.runtime;
        let sesion = banco.session.clone();
        let drenaje = s.spawn(move || runtime.drain());
        entro.recv_timeout(TOPE).unwrap();
        let mut seguir = Some(seguir);
        let medida = medir(
            "callback trabado",
            move || sesion.close(CERO),
            || {
                drop(seguir.take());
            },
        );
        assert!(medida.antes, "el cierre esperó al callback");
        drop(seguir);
        drenaje.join().unwrap();
    });
}
