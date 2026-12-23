//! Carreras del §11, cada una en los dos órdenes posibles con compuertas. Al final,
//! las mismas sin compuertas y repetidas.
//!
//! El punto que las decide es el mutex del registro de la tarea: quien fija primero su
//! resultado gana. Lo publicado tiene que corresponder siempre a ese resultado.

use super::*;
use crate::state::task::{TaskFailure, TaskPhase};

fn vencida() -> Option<TaskOutcome> {
    Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded))
}

const HORA: Duration = Duration::from_secs(3600);

/// Pasa dos horas en el reloj simulado.
fn vencer(executor: &ExecutorHandle) {
    executor.tick(Instant::now() + 2 * HORA);
}

fn con_plazo(plazo: Duration) -> TaskOptions {
    TaskOptions {
        deadline: Some(plazo),
    }
}

/// El cierre gana aunque la tarea ya esté por publicar `resultado`.
fn cierre_gana(resultado: impl FnOnce() -> Result<String, String> + Send + 'static) {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let puerta = banco.pausar(PausePoint::PublishAfterLatchCheck);
    let tarea = banco.cargar(&r, move |_| resultado());
    puerta.wait_reached();
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (1, 1));
    assert_eq!(r.snapshot(), listo("viejo"));
    puerta.release();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(tarea.outcome(), cerrada(), "un solo resultado terminal");
    assert_eq!(r.snapshot(), listo("viejo"), "lo tardío no se publica");
    assert_eq!(r.failure(), None);
}

#[test]
fn c01_contra_una_publicacion_exitosa() {
    cierre_gana(|| Ok("tardía".into()));
    // Y al revés: publicada antes, el cierre no la toca.
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let tarea = banco.cargar(&r, |_| Ok("nueva".into()));
    hasta("publica", || tarea.outcome().is_some());
    let informe = banco.session.close(TOPE);
    assert_eq!((informe.cancelled, informe.still_running), (0, 0));
    assert_eq!(tarea.outcome(), Some(TaskOutcome::Completed));
    assert_eq!(r.snapshot(), listo("nueva"));
}

#[test]
fn c02_contra_una_publicacion_fallida() {
    cierre_gana(|| Err("tardío".into()));
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let tarea = banco.cargar(&r, |_| Err("sin servicio".into()));
    hasta("publica", || tarea.outcome().is_some());
    assert_eq!(banco.session.close(TOPE).cancelled, 0);
    assert_eq!(tarea.outcome(), Some(TaskOutcome::Failed));
    assert_eq!(r.snapshot(), ResourceState::Failed("sin servicio".into()));
}

#[test]
fn c03_contra_un_panico() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (arranco, espera) = mpsc::channel();
    let (seguir, orden) = mpsc::channel::<()>();
    let tarea = banco.cargar(&r, move |_| {
        let _ = arranco.send(());
        let _ = orden.recv();
        std::panic::resume_unwind(Box::new("de la tarea"))
    });
    espera.recv_timeout(TOPE).unwrap();
    assert_eq!(banco.session.close(CERO).cancelled, 1);
    drop(seguir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!(tarea.outcome(), cerrada());
    assert_eq!((r.snapshot(), r.failure()), (listo("viejo"), None));

    let sesion = banco.executor.open_session();
    let tarea = banco.cargar_en(&sesion, &r, |_| {
        std::panic::resume_unwind(Box::new("de la tarea"))
    });
    hasta("entra en pánico", || {
        r.failure() == Some(TaskFailure::Panicked)
    });
    assert_eq!(sesion.close(TOPE).cancelled, 0);
    assert!(matches!(tarea.outcome(), Some(TaskOutcome::Panicked(_))));
}

#[test]
fn c04_contra_un_vencimiento() {
    // Vence primero: el cierre no la cuenta ni le cambia el resultado.
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada_con(&banco.session, &r, "tardía", con_plazo(HORA));
    vencer(&banco.executor);
    assert_eq!(tarea.outcome(), vencida());
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (0, 1));
    assert_eq!(tarea.outcome(), vencida());
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
    drop(abrir);
}

#[test]
fn c04b_el_cierre_desarma_el_plazo_y_no_apaga_el_temporizador() {
    // Con el hilo temporizador de verdad. Se cierra primero: ya no vence.
    let banco = Banco::nuevo(2);
    let armados = || banco.executor.timer().armed();
    let mut abiertas = Vec::new();
    for _ in 0..2 {
        // En la segunda vuelta el temporizador ya pasó por el cierre de otra sesión.
        let sesion = banco.executor.open_session();
        let r = banco.con_valor("viejo");
        let (tarea, abrir) = banco.bloqueada_con(&sesion, &r, "tardía", con_plazo(HORA));
        assert_eq!(armados(), 1);
        assert_eq!(sesion.close(CERO).cancelled, 1);
        assert_eq!(armados(), 0, "no queda ningún plazo");
        abiertas.push((r, tarea, abrir));
    }
    // Y sigue venciendo lo de las demás sesiones.
    let otra = banco.executor.open_session();
    let r = banco.con_valor("viejo");
    let ultima = admitida(r.load_cancellable_in(&otra, con_plazo(ms(5)), |token| {
        while !token.is_cancelled() {
            thread::yield_now();
        }
        Err("cancelada".into())
    }));
    hasta("vence", || ultima.outcome() == vencida());
    for (r, tarea, abrir) in abiertas {
        drop(abrir);
        hasta("retorna", || tarea.is_finished());
        assert_eq!((tarea.outcome(), r.failure()), (cerrada(), None));
    }
}

#[test]
fn c05_contra_una_cancelacion_manual() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía");
    assert!(r.cancel());
    assert_eq!(
        banco.session.close(CERO).cancelled,
        0,
        "ya estaba cancelada"
    );
    assert!(!r.cancel() && !tarea.cancel());
    let explicita = TaskOutcome::Cancelled(Interrupted::Cancelled(CancelReason::Explicit));
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!(tarea.outcome(), Some(explicita));

    // Decidida por el cierre y sin publicar: cancelar no gana, pero cuando vuelve el
    // recurso ya salió de `Loading`.
    let sesion = banco.executor.open_session();
    let (tarea, abrir) = banco.bloqueada_en(&sesion, &r, "tardía");
    let puerta = banco.pausar(PausePoint::CloseDecided);
    thread::scope(|s| {
        let cierre = s.spawn(|| sesion.close(CERO));
        puerta.wait_reached();
        assert!(!tarea.cancel());
        assert_eq!(r.snapshot(), listo("viejo"));
        assert_eq!(tarea.outcome(), cerrada());
        puerta.release();
        assert_eq!(cierre.join().unwrap().cancelled, 1);
    });
    drop(abrir);
}

#[test]
fn c06_contra_un_reset() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("de la cuenta A");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía de A");
    let puerta = banco.pausar(PausePoint::CloseDecided);
    thread::scope(|s| {
        let cierre = s.spawn(|| banco.session.close(CERO));
        puerta.wait_reached();
        assert!(r.reset());
        assert_eq!(r.snapshot(), ResourceState::Idle);
        puerta.release();
        assert_eq!(cierre.join().unwrap().cancelled, 1);
    });
    // El cierre no repone lo que el reset borró.
    assert_eq!(r.snapshot(), ResourceState::Idle);
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!((r.snapshot(), r.value()), (ResourceState::Idle, None));
}

#[test]
fn c07_contra_una_admision() {
    // Reservada y sin slot cuando se cierra: se rechaza y no queda rastro.
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let puerta = banco.pausar(PausePoint::AfterReserve);
    let corrio = Arc::new(AtomicBool::new(false));
    thread::scope(|s| {
        let admision = {
            let (corrio, r, sesion) = (Arc::clone(&corrio), r.clone(), &banco.session);
            s.spawn(move || {
                r.load_cancellable_in(sesion, TaskOptions::default(), move |_| {
                    corrio.store(true, SeqCst);
                    Ok("no".into())
                })
            })
        };
        puerta.wait_reached();
        let informe = banco.session.close(CERO);
        assert_eq!(informe.still_running, 0);
        puerta.release();
        assert!(matches!(
            admision.join().unwrap(),
            Admission::Rejected(RejectReason::ShuttingDown)
        ));
    });
    assert_eq!(r.snapshot(), listo("viejo"));
    // Después del cierre, ninguna.
    let tarde = r.load_cancellable_in(&banco.session, TaskOptions::default(), |_| Ok("no".into()));
    assert!(matches!(
        tarde,
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
    banco.exigir_vacio();
    assert!(!corrio.load(SeqCst));
}

#[test]
fn c07b_en_el_slot_y_sin_encolar() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let puerta = banco.pausar(PausePoint::AfterRegister);
    thread::scope(|s| {
        let admision = {
            let (r, sesion) = (r.clone(), &banco.session);
            s.spawn(move || {
                r.load_cancellable_in(sesion, TaskOptions::default(), |_| Ok("no".into()))
            })
        };
        puerta.wait_reached();
        assert!(r.is_loading(), "ya abrió su época");
        assert_eq!(banco.session.close(CERO).cancelled, 1);
        assert_eq!(r.snapshot(), listo("viejo"));
        puerta.release();
        assert!(matches!(admision.join().unwrap(), Admission::Rejected(_)));
    });
    assert_eq!(r.snapshot(), listo("viejo"));
    banco.exigir_vacio();
}

#[test]
fn c08_contra_el_inicio_de_la_ejecucion() {
    // Fuera de la cola y sin empezar: no empieza.
    for punto in [PausePoint::AfterDequeue, PausePoint::WorkerGate] {
        let banco = Banco::nuevo(1);
        let r = banco.con_valor("viejo");
        let puerta = banco.pausar(punto);
        let tarea = banco.cargar(&r, |_| panic!("no debe correr"));
        puerta.wait_reached();
        assert_eq!(tarea.phase(), TaskPhase::Queued);
        let informe = banco.session.close(CERO);
        assert_eq!((informe.cancelled, informe.still_running), (1, 0));
        puerta.release();
        banco.exigir_vacio();
        assert_eq!((tarea.outcome(), r.snapshot()), (cerrada(), listo("viejo")));
    }
}

#[test]
fn c09_contra_una_tarea_pendiente() {
    // La activa corre, su reemplazo espera sin `Loading` propio.
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let (activa, abrir) = banco.bloqueada(&r, "tardía");
    let pendiente = banco.cargar(&r, |_| panic!("no debe correr"));
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.finished_in_time), (2, 1));
    assert_eq!(informe.still_running, 1);
    assert_eq!(pendiente.outcome(), cerrada());
    drop(abrir);
    hasta("retorna", || activa.is_finished());
    banco.exigir_vacio();
    assert_eq!(r.snapshot(), listo("viejo"));
}

#[test]
fn c10_contra_la_promocion_de_una_pendiente() {
    // La pendiente es de otra sesión: cerrar la primera la promueve y corre.
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let otra = banco.executor.open_session();
    let primera = banco.cargar(&r, |_| panic!("no debe correr"));
    let segunda = banco.cargar_en(&otra, &r, |_| Ok("de la otra sesión".into()));
    assert_eq!(banco.session.close(CERO).cancelled, 1);
    assert_eq!(primera.outcome(), cerrada());
    assert!(r.is_loading(), "la promovida abrió su carga");
    drop(ocupado);
    hasta("corre", || segunda.is_finished());
    assert_eq!(r.snapshot(), listo("de la otra sesión"));

    // Las dos sesiones cerradas, con el recurso retenido: ninguna corre ni espera.
    let banco2 = (banco.executor.open_session(), banco.executor.open_session());
    let ocupado = banco.ocupar(1);
    let una = banco.cargar_en(&banco2.0, &r, |_| panic!("no debe correr"));
    let dos = banco.cargar_en(&banco2.1, &r, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&r);
    let medida = medir(
        "promoción con el recurso retenido",
        || (banco2.0.close(CERO), banco2.1.close(CERO)),
        || retenido.soltar(),
    );
    assert!(medida.antes, "un cierre esperó al recurso retenido");
    assert_eq!((medida.valor.0.cancelled, medida.valor.1.cancelled), (1, 1));
    retenido.soltar();
    drop(ocupado);
    hasta("terminan", || {
        una.outcome() == cerrada() && dos.outcome() == cerrada()
    });
    assert_eq!(r.snapshot(), listo("de la otra sesión"));
}

#[test]
fn c11_contra_el_fin_de_la_ultima_tarea() {
    // Sin compuertas posibles dentro del worker: se repite con los dos hilos largados
    // juntos y se exige que las cuentas cierren siempre.
    let banco = Banco::nuevo(2);
    for _ in 0..300 {
        let sesion = banco.executor.open_session();
        let r = banco.con_valor("viejo");
        let (tarea, abrir) = banco.bloqueada_en(&sesion, &r, "nueva");
        let salida = Barrier::new(2);
        let informe = thread::scope(|s| {
            let cierre = s.spawn(|| {
                salida.wait();
                sesion.close(TOPE)
            });
            salida.wait();
            drop(abrir);
            cierre.join().unwrap()
        });
        // Si terminó antes de que el cierre mirara la sesión, ya no está registrada.
        let contadas = informe.finished_in_time + informe.still_running;
        let termino_antes = tarea.outcome() == Some(TaskOutcome::Completed);
        assert!(
            contadas == 1 || contadas == 0 && termino_antes,
            "{informe:?}"
        );
        assert_eq!(informe.still_running, 0, "alcanzó el plazo");
        coherente(&tarea, &r, informe.cancelled);
    }
    hasta("no quedan sesiones", || {
        banco.executor.load().closed_sessions == 0
    });
}

/// Lo publicado corresponde al resultado, y el informe del cierre también.
#[track_caller]
fn coherente(tarea: &TaskHandle, r: &Texto, canceladas: usize) {
    match tarea.outcome().expect("tiene resultado") {
        TaskOutcome::Completed => {
            assert_eq!((r.snapshot(), canceladas), (listo("nueva"), 0));
        }
        otro => {
            assert_eq!(Some(otro), cerrada());
            assert_eq!((r.snapshot(), canceladas), (listo("viejo"), 1));
        }
    }
}

#[test]
fn c12_contra_el_aviso_de_fin() {
    let banco = Banco::nuevo(2);
    for _ in 0..300 {
        let sesion = banco.executor.open_session();
        let r = banco.con_valor("viejo");
        let (tarea, abrir) = banco.bloqueada_en(&sesion, &r, "nueva");
        let avisos = Arc::new(AtomicUsize::new(0));
        let salida = Barrier::new(2);
        let informe = thread::scope(|s| {
            let cierre = s.spawn(|| {
                let avisos = Arc::clone(&avisos);
                salida.wait();
                sesion.close_detached(Box::new(move |fin| {
                    assert_eq!(fin.residual, 1);
                    avisos.fetch_add(1, SeqCst);
                }))
            });
            salida.wait();
            drop(abrir);
            cierre.join().unwrap()
        });
        hasta("retorna", || tarea.is_finished());
        hasta("la sesión sale del pool", || {
            banco.executor.load().closed_sessions == 0
        });
        // Exactamente uno si quedó activa; ninguno si ya había terminado.
        if informe.still_running == 1 {
            hasta("avisa", || avisos.load(SeqCst) == 1);
        }
        assert!(avisos.load(SeqCst) <= 1);
        coherente(&tarea, &r, informe.cancelled);
    }
}

#[test]
fn c13_contra_un_destructor() {
    // El destructor de una tarea en cola cierra la misma sesión que la está cerrando.
    struct Cierra(SessionHandle, mpsc::Sender<ShutdownReport>);
    impl Drop for Cierra {
        fn drop(&mut self) {
            let _ = self.1.send(self.0.close(TOPE));
        }
    }
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let (tx, rx) = mpsc::channel();
    let cierra = Cierra(banco.session.clone(), tx);
    banco.cargar(&r, move |_| {
        let _ = &cierra;
        panic!("no debe correr")
    });
    let informe = banco.session.close(TOPE);
    assert_eq!((informe.cancelled, informe.still_running), (1, 0));
    assert_eq!(informe.pending_cleanup, 0);
    let interno = rx.recv_timeout(TOPE).expect("no se espera a sí mismo");
    assert_eq!((interno.cancelled, interno.still_running), (0, 0));
    assert!(informe.elapsed < TOPE && interno.elapsed < TOPE);
    drop(ocupado);
}

#[test]
fn c14_contra_otro_cierre() {
    let banco = Banco::nuevo(2);
    for _ in 0..200 {
        let sesion = banco.executor.open_session();
        let recursos: Vec<_> = (0..6).map(|_| banco.con_valor("viejo")).collect();
        let (corriendo, abrir) = banco.bloqueada_en(&sesion, &recursos[0], "tardía");
        for r in &recursos[1..] {
            banco.cargar_en(&sesion, r, |_| Ok("nueva".into()));
        }
        let salida = Barrier::new(3);
        let informes: Vec<_> = thread::scope(|s| {
            let hilos: Vec<_> = (0..3)
                .map(|_| {
                    s.spawn(|| {
                        salida.wait();
                        sesion.close(CERO)
                    })
                })
                .collect();
            hilos.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let canceladas: usize = informes.iter().map(|i| i.cancelled).sum();
        let completas = recursos
            .iter()
            .filter(|r| r.snapshot() == listo("nueva"))
            .count();
        assert_eq!(canceladas + completas, 6, "cada una una sola vez");
        // La bloqueada siempre; el otro worker puede estar con alguna más.
        assert!(informes.iter().all(|i| matches!(i.still_running, 1 | 2)));
        drop(abrir);
        hasta("retorna", || corriendo.is_finished());
    }
    hasta("no quedan sesiones", || {
        banco.executor.load().closed_sessions == 0
    });
}

#[test]
fn c15_sesion_contra_el_pool() {
    let mut banco = Banco::nuevo(2);
    for _ in 0..60 {
        let r = banco.con_valor("viejo");
        let en_cola = banco.con_valor("viejo");
        let ocupado = banco.ocupar(1);
        let (tarea, abrir) = banco.bloqueada(&r, "tardía");
        banco.cargar(&en_cola, |_| panic!("no debe correr"));
        let salida = Barrier::new(2);
        let (sesion, pool) = thread::scope(|s| {
            let cierre = s.spawn(|| {
                salida.wait();
                banco.session.close(CERO)
            });
            salida.wait();
            let pool = banco.executor.shutdown(CERO);
            (cierre.join().unwrap(), pool)
        });
        assert_eq!(
            sesion.cancelled + pool.cancelled,
            3,
            "cada una una sola vez"
        );
        assert_eq!((sesion.still_running, pool.still_running), (1, 2));
        drop((abrir, ocupado));
        hasta("retorna", || tarea.is_finished());
        assert_eq!(banco.executor.shutdown(TOPE).still_running, 0);
        assert_eq!(
            (r.snapshot(), en_cola.snapshot()),
            (listo("viejo"), listo("viejo"))
        );
        // Generación nueva para la próxima vuelta.
        banco.executor = test_executor(PoolConfig {
            workers: 2,
            queue_capacity: 16,
            legacy_threads: 0,
        });
        banco.session = banco.executor.open_session();
    }
}

#[test]
fn c16_vence_con_el_recurso_retenido() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada_con(&banco.session, &r, "tardía", con_plazo(HORA));
    let mut retenido = Retenido::nuevo(&r);
    let executor = banco.executor.clone();
    // Como el hilo temporizador, no vuelve hasta resolver lo que apartó.
    let temporizador = thread::spawn(move || vencer(&executor));
    hasta("el temporizador la aparta", || {
        banco.executor.timer().set_aside() == 1
    });
    // Venció, pero su resultado todavía no se fijó: decide el cierre.
    let medida = medir(
        "vencida y retenida",
        || banco.session.close(CERO),
        || {
            retenido.soltar();
        },
    );
    assert!(medida.antes, "el cierre esperó al recurso retenido");
    assert_eq!(medida.valor.cancelled, 1);
    retenido.soltar();
    hasta("se publica", || r.snapshot() == listo("viejo"));
    assert_eq!((tarea.outcome(), r.failure()), (cerrada(), None));
    temporizador.join().expect("el temporizador la olvida");
    assert_eq!(banco.executor.timer().set_aside(), 0);
    assert_eq!(banco.executor.timer().armed(), 0);
    drop(abrir);
}

#[test]
fn c17_respuesta_tardia_despues_del_vencimiento() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada_con(&banco.session, &r, "tardía", con_plazo(HORA));
    vencer(&banco.executor);
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (0, 1));
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!((tarea.outcome(), r.snapshot()), (vencida(), listo("viejo")));
    assert_eq!(r.failure(), Some(TaskFailure::TimedOut));
}

#[test]
fn c18_respuesta_tardia_despues_del_cambio_de_cuenta() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("pedidos de A");
    let (tarea, abrir) = banco.bloqueada(&r, "más pedidos de A");
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let _suscripcion = {
        let vistos = Arc::clone(&vistos);
        r.state()
            .subscribe(move |estado: &ResourceState<String, String>| {
                vistos.lock().unwrap().push(estado.clone());
            })
    };
    assert_eq!(banco.session.close(CERO).still_running, 1);
    assert!(r.reset());
    let de_b = banco.executor.open_session();
    let nueva = banco.cargar_en(&de_b, &r, |_| Ok("pedidos de B".into()));
    // Una carga nueva del mismo recurso espera a que la anterior retorne (ASYNC-005).
    assert_eq!(nueva.phase(), TaskPhase::Queued);
    drop(abrir);
    hasta("corre la de B", || nueva.is_finished());
    assert!(tarea.is_finished());
    assert_eq!(r.snapshot(), listo("pedidos de B"));
    banco.drenar();
    let vistos = vistos.lock().unwrap();
    assert!(!vistos.contains(&listo("más pedidos de A")));
    assert!(!vistos.contains(&listo("pedidos de A")), "{vistos:?}");
}

#[test]
fn c19_reutilizar_el_recurso_despues_del_cierre() {
    // Retenido durante el cierre: la operación siguiente ya lo encuentra cancelado,
    // la haga quien la haga, sin depender del hilo de publicación.
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let ocupado = banco.ocupar(2);
    let encolada = banco.cargar(&r, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&r);
    assert_eq!(banco.session.close(CERO).cancelled, 1);
    assert_eq!(encolada.outcome(), None, "todavía no se publicó");
    assert_eq!(encolada.phase(), TaskPhase::Queued, "ni lo parece");
    let otra = banco.executor.open_session();
    let siguiente = thread::scope(|s| {
        let siguiente = s.spawn(|| banco.cargar_en(&otra, &r, |_| Ok("nueva".into())));
        retenido.soltar();
        siguiente.join().unwrap()
    });
    assert_eq!(encolada.outcome(), cerrada());
    assert!(r.is_loading(), "la nueva abrió su carga");
    drop(ocupado);
    hasta("corre", || siguiente.is_finished());
    assert_eq!(r.snapshot(), listo("nueva"));
}

#[test]
fn c20_sesion_nueva_con_tareas_anteriores_activas() {
    let banco = Banco::nuevo(2);
    let viejo = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&viejo, "tardía");
    assert_eq!(banco.session.close(CERO).still_running, 1);
    let nueva = banco.executor.open_session();
    let r = banco.con_valor("otro");
    let carga = banco.cargar_en(&nueva, &r, |_| Ok("nueva".into()));
    hasta("la nueva corre", || carga.is_finished());
    assert_eq!(r.snapshot(), listo("nueva"));
    assert!(!tarea.is_finished());
    let informe = nueva.close(TOPE);
    // Puede no haberse dado de baja todavía; entonces cuenta como terminada.
    assert_eq!((informe.cancelled, informe.still_running), (0, 0));
    drop(abrir);
}

/// Las mismas carreras, sin compuertas: cerrar mientras se admite, se publica, se
/// cancela, se vence, se borra y se retiene el mismo recurso.
#[test]
fn c21_todas_a_la_vez() {
    let banco = Banco::crear(3, 64);
    for vuelta in 0..200_u64 {
        let sesion = banco.executor.open_session();
        let recursos: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
        let corrieron = AtomicUsize::new(0);
        let cancelo = AtomicUsize::new(0);
        let salida = Barrier::new(4);
        let tareas = Mutex::new(Vec::new());
        let informe = thread::scope(|s| {
            s.spawn(|| {
                salida.wait();
                for r in recursos.iter().chain(&recursos) {
                    let plazo = con_plazo(Duration::from_micros(vuelta * 3));
                    let opciones = if vuelta % 3 == 0 {
                        plazo
                    } else {
                        TaskOptions::default()
                    };
                    let admision = r.load_cancellable_in(&sesion, opciones, |_| Ok("nueva".into()));
                    if let Admission::Accepted(h) | Admission::Replaced(h) = admision {
                        tareas.lock().unwrap().push(h);
                    }
                }
            });
            s.spawn(|| {
                salida.wait();
                for r in &recursos {
                    cancelo.fetch_add(usize::from(r.cancel()), SeqCst);
                }
            });
            s.spawn(|| {
                salida.wait();
                for r in &recursos {
                    let _ = r.state().update(|_| {
                        corrieron.fetch_add(1, SeqCst);
                    });
                }
            });
            salida.wait();
            for _ in 0..vuelta % 50 {
                std::hint::spin_loop();
            }
            sesion.close(TOPE)
        });
        assert_eq!(informe.still_running, 0);
        let tareas = tareas.into_inner().unwrap();
        hasta("todas terminan con resultado", || {
            tareas
                .iter()
                .all(|t| t.is_finished() && t.outcome().is_some())
        });
        for r in &recursos {
            let estado = r.snapshot();
            assert!(
                estado == listo("viejo") || estado == listo("nueva"),
                "vuelta {vuelta}: {estado:?}"
            );
        }
    }
    banco.exigir_vacio();
    assert_eq!(banco.executor.load().closed_sessions, 0);
    assert_eq!(banco.executor.timer().armed(), 0);
}
