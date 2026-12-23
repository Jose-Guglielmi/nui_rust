//! Plazo del cierre, informe y sesiones: qué cuenta cada campo y qué no se espera.

use super::*;
use crate::state::resource::ResourceState::Idle;
use crate::state::signal::Signal;
use crate::state::task::TaskPhase;

/// Suma de los campos que reparten las tareas registradas.
fn registradas(informe: &ShutdownReport) -> usize {
    informe.finished_in_time + informe.still_running
}

#[test]
fn p01_sin_tareas_no_espera() {
    let banco = Banco::nuevo(2);
    let antes = banco.executor.session_count();
    for plazo in [CERO, ms(10), TOPE] {
        let sesion = banco.executor.open_session();
        let informe = sesion.close(plazo);
        assert_eq!(
            informe,
            ShutdownReport {
                elapsed: informe.elapsed,
                ..ShutdownReport::default()
            }
        );
        assert!(informe.elapsed < TOPE);
    }
    assert_eq!(banco.executor.session_count(), antes);
}

#[test]
fn p02_cerrar_dos_veces() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía");
    let primero = banco.session.close(CERO);
    let segundo = banco.session.close(CERO);
    assert_eq!((primero.cancelled, segundo.cancelled), (1, 0));
    assert_eq!((primero.still_running, segundo.still_running), (1, 1));
    drop(abrir);
    // El tercero sirve para esperar lo que quedaba.
    let tercero = banco.session.close(TOPE);
    assert_eq!(tercero.still_running, 0);
    assert!(tarea.is_finished());
    let cuarto = banco.session.close(TOPE);
    assert_eq!((registradas(&cuarto), cuarto.cancelled), (0, 0));
}

#[test]
fn p03_un_plazo_amplio_retorna_apenas_terminan() {
    let banco = Banco::nuevo(2);
    let recursos: Vec<_> = (0..2).map(|_| banco.con_valor("viejo")).collect();
    for r in &recursos {
        banco.cargar(r, |token| {
            while !token.is_cancelled() {
                thread::yield_now();
            }
            Err("cancelada".into())
        });
    }
    let informe = banco.session.close(Duration::from_secs(3600));
    assert_eq!((informe.finished_in_time, informe.still_running), (2, 0));
    assert_eq!(informe.pending_cleanup, 0);
    for r in &recursos {
        assert_eq!(r.snapshot(), listo("viejo"));
    }
}

#[test]
fn p04_el_plazo_es_uno_para_todas() {
    // Cuatro tareas que no retornan: se espera una vez el plazo, no cuatro.
    let banco = Banco::nuevo(4);
    let recursos: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
    let _abrir: Vec<_> = recursos
        .iter()
        .map(|r| banco.bloqueada(r, "tardía"))
        .collect();
    let informe = banco.session.close(ms(150));
    assert_eq!((informe.cancelled, informe.still_running), (4, 4));
    assert!(informe.elapsed >= ms(150) && informe.elapsed < ms(450));
}

#[test]
fn p05_una_pendiente_no_reinicia_el_plazo() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let (_tarea, _abrir) = banco.bloqueada(&r, "tardía");
    banco.cargar(&r, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&r);
    let medida = medir(
        "pendiente",
        || banco.session.close(ms(60)),
        || {
            retenido.soltar();
        },
    );
    assert!(medida.antes && medida.valor.elapsed < ms(300));
    assert_eq!((medida.valor.cancelled, medida.valor.still_running), (2, 1));
    assert_eq!(medida.valor.pending_cleanup, 1, "la que no llegó a correr");
}

#[test]
fn p06_el_informe_no_da_por_terminado_lo_que_sigue() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía");
    let encolada = banco.con_valor("viejo");
    banco.cargar(&encolada, |_| panic!("no debe correr"));
    let informe = banco.session.close(ms(20));
    assert_eq!((informe.finished_in_time, informe.still_running), (1, 1));
    assert_eq!(registradas(&informe), 2, "cada una una vez");
    assert!(!tarea.is_finished());
    assert_eq!(tarea.phase(), TaskPhase::Running);
    assert_eq!(tarea.outcome(), cerrada(), "cancelada, pero corriendo");
    drop(abrir);
}

#[test]
fn p07_la_limpieza_pendiente_se_informa_y_termina_sola() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let tarea = banco.cargar(&r, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&r);
    let informe = banco.session.close(CERO);
    assert_eq!((informe.finished_in_time, informe.pending_cleanup), (1, 1));
    assert_eq!(tarea.outcome(), None, "el recurso sigue en `Loading`");
    assert!(r.is_loading());
    retenido.soltar();
    hasta("se publica sin que nadie toque el recurso", || {
        r.snapshot() == listo("viejo")
    });
    assert_eq!(tarea.outcome(), cerrada());
    drop(ocupado);
}

#[test]
fn p08_si_se_suelta_dentro_del_plazo_no_queda_nada() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    banco.cargar(&r, |_| panic!("no debe correr"));
    let retenido = Retenido::con(&r, ms(60));
    let informe = banco.session.close(TOPE);
    assert!(retenido.esta_suelto(), "esperó dentro de su plazo");
    assert!(informe.elapsed < TOPE);
    assert_eq!((informe.finished_in_time, informe.pending_cleanup), (1, 0));
    assert_eq!(r.snapshot(), listo("viejo"));
    drop(ocupado);
}

#[test]
fn p09_shutdown_repetido_y_despues_de_cerrar() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let (_tarea, abrir) = banco.bloqueada(&r, "tardía");
    assert_eq!(banco.session.close(CERO).cancelled, 1);
    let primero = banco.executor.shutdown(CERO);
    assert_eq!((primero.cancelled, primero.still_running), (0, 1));
    drop(abrir);
    let segundo = banco.executor.shutdown(TOPE);
    assert_eq!(segundo.still_running, 0);
    let tercero = banco.executor.shutdown(TOPE);
    assert_eq!((registradas(&tercero), tercero.cancelled), (0, 0));
    assert_eq!(banco.session.close(TOPE).cancelled, 0);
    assert_eq!(banco.executor.counters().live_workers, 0);
}

#[test]
fn p10_shutdown_sin_tareas() {
    let banco = Banco::nuevo(4);
    let informe = banco.executor.shutdown(TOPE);
    assert_eq!((registradas(&informe), informe.cancelled), (0, 0));
    assert!(informe.elapsed < TOPE);
    assert_eq!(banco.executor.counters().live_workers, 0);
}

#[test]
fn p11_shutdown_suma_todas_las_sesiones() {
    let banco = Banco::nuevo(3);
    let sesiones: Vec<_> = (0..3).map(|_| banco.executor.open_session()).collect();
    let recursos: Vec<_> = (0..3).map(|_| banco.con_valor("viejo")).collect();
    let _abrir: Vec<_> = sesiones
        .iter()
        .zip(&recursos)
        .map(|(s, r)| banco.bloqueada_en(s, r, "tardía"))
        .collect();
    let mut retenidos: Vec<_> = recursos.iter().map(Retenido::nuevo).collect();
    let medida = medir(
        "tres sesiones retenidas",
        || banco.executor.shutdown(ms(40)),
        || retenidos.iter_mut().for_each(Retenido::soltar),
    );
    assert!(medida.antes);
    assert_eq!((medida.valor.cancelled, medida.valor.still_running), (3, 3));
    assert!(sesiones.iter().all(SessionHandle::is_closed));
}

/// Con el pool apagado no quedan workers: publica el hilo de publicación.
#[test]
fn p12_se_publica_aunque_el_pool_ya_no_tenga_workers() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let en_cola = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía");
    banco.cargar(&en_cola, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&en_cola);
    let informe = banco.executor.shutdown(CERO);
    assert_eq!((informe.cancelled, informe.pending_cleanup), (2, 1));
    drop(abrir);
    hasta("salen los workers", || {
        banco.executor.counters().live_workers == 0
    });
    assert!(en_cola.is_loading() && tarea.is_finished());
    retenido.soltar();
    hasta("se publica", || en_cola.snapshot() == listo("viejo"));
    hasta("el hilo de publicación termina", || {
        banco.executor.helper_threads() == 0
    });
}

/// Sin poder crear hilos y con todos los workers ocupados, el recurso no se pierde:
/// lo publica la próxima operación o el primer worker que se libere.
#[test]
fn p13_sin_hilo_de_publicacion_lo_hace_el_primer_worker_libre() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    banco.cargar(&r, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&r);
    banco.executor.fail_helpers(true);
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.pending_cleanup), (1, 1));
    retenido.soltar();
    assert!(r.is_loading(), "nadie pudo publicarlo");
    drop(ocupado);
    hasta("lo publica el worker", || r.snapshot() == listo("viejo"));
    banco.executor.fail_helpers(false);
}

/// Cerrar desde un reductor: ese hilo no puede escribir ninguna señal. Antes entraba en
/// pánico a mitad del cierre, con el resto de las tareas sin cancelar.
#[test]
fn p14_desde_un_reductor() {
    let banco = Banco::nuevo(3);
    let recursos: Vec<_> = (0..3).map(|_| banco.con_valor("viejo")).collect();
    let _abrir: Vec<_> = recursos
        .iter()
        .map(|r| banco.bloqueada(r, "tardía"))
        .collect();
    let otra = Signal::new_in(0, Arc::clone(&banco.hub));
    let mut informe = None;
    let _ = otra.update(|n| {
        informe = Some(banco.session.close(CERO));
        *n = 1;
    });
    let informe = informe.expect("el reductor corrió entero");
    assert_eq!((informe.cancelled, informe.still_running), (3, 3));
    assert_eq!(otra.get(), 1);
    hasta("lo publica el pool", || {
        recursos.iter().all(|r| r.snapshot() == listo("viejo"))
    });
}

/// El reductor es del propio recurso de la tarea: lo tiene tomado quien cierra.
#[test]
fn p15_desde_un_reductor_del_propio_recurso() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, _abrir) = banco.bloqueada(&r, "tardía");
    let ocupado = banco.con_valor("viejo");
    banco.cargar(&ocupado, |_| panic!("no debe correr"));
    let mut informe = None;
    let _ = r.state().update(|_| {
        informe = Some(banco.session.close(TOPE));
    });
    let informe = informe.expect("no se espera a sí mismo");
    assert_eq!((informe.cancelled, informe.still_running), (2, 1));
    hasta("se publica al salir", || r.snapshot() == listo("viejo"));
    assert_eq!(tarea.outcome(), cerrada());
}

#[test]
fn p16_dos_tareas_que_se_cierran_entre_si_no_se_traban() {
    let banco = Banco::nuevo(2);
    let sesiones = [banco.executor.open_session(), banco.executor.open_session()];
    let recursos = [banco.con_valor("viejo"), banco.con_valor("viejo")];
    let salida = Arc::new(Barrier::new(2));
    let (tx, rx) = mpsc::channel();
    for n in 0..2 {
        let (ajena, salida, tx) = (sesiones[1 - n].clone(), Arc::clone(&salida), tx.clone());
        banco.cargar_en(&sesiones[n], &recursos[n], move |_| {
            salida.wait();
            let _ = tx.send(ajena.close(ms(50)));
            Ok("no debe verse".into())
        });
    }
    // Cada una espera a la otra: lo que las suelta es su plazo.
    for _ in 0..2 {
        let informe = rx.recv_timeout(TOPE).expect("el plazo las suelta");
        assert_eq!(informe.cancelled, 1);
    }
    for r in &recursos {
        assert_eq!(r.snapshot(), listo("viejo"));
    }
}

#[test]
fn p17_un_worker_apaga_su_propio_pool() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let (tx, rx) = mpsc::channel();
    let executor = banco.executor.clone();
    banco.cargar(&r, move |_| {
        let _ = tx.send(executor.shutdown(TOPE));
        Ok("no debe verse".into())
    });
    let informe = rx.recv_timeout(TOPE).expect("no se espera a sí mismo");
    assert_eq!((informe.cancelled, informe.still_running), (1, 1));
    assert!(informe.elapsed < TOPE);
    hasta("sale el último worker", || {
        banco.executor.counters().live_workers == 0
    });
    assert_eq!(r.snapshot(), listo("viejo"));
}

#[test]
fn p18_cerrar_una_sesion_no_espera_a_otra() {
    let banco = Banco::nuevo(2);
    let (a, b) = (banco.con_valor("viejo"), banco.con_valor("viejo"));
    let otra = banco.executor.open_session();
    let (de_otra, abrir) = banco.bloqueada_en(&otra, &a, "nueva");
    let mut retenido = Retenido::nuevo(&a);
    let tarea = banco.cargar(&b, |_| Ok("nueva".into()));
    hasta("corre", || tarea.is_finished());
    let medida = medir(
        "sesión ajena retenida",
        || banco.session.close(TOPE),
        || {
            retenido.soltar();
        },
    );
    assert!(medida.antes, "esperó a la otra sesión");
    assert_eq!(de_otra.outcome(), None, "la otra sigue viva");
    retenido.soltar();
    drop(abrir);
    hasta("publica", || a.snapshot() == listo("nueva"));
}

#[test]
fn p19_varias_sesiones_a_la_vez() {
    let banco = Banco::crear(4, 64);
    let sesiones: Vec<_> = (0..8).map(|_| banco.executor.open_session()).collect();
    let recursos: Vec<_> = (0..32).map(|_| banco.con_valor("viejo")).collect();
    let ocupado = banco.ocupar(4);
    for (n, r) in recursos.iter().enumerate() {
        banco.cargar_en(&sesiones[n % 8], r, |_| panic!("no debe correr"));
    }
    let mut retenidos: Vec<_> = recursos.iter().take(4).map(Retenido::nuevo).collect();
    let medida = medir(
        "ocho sesiones a la vez",
        || {
            thread::scope(|s| {
                let hilos: Vec<_> = sesiones
                    .iter()
                    .map(|sesion| s.spawn(|| sesion.close(ms(20))))
                    .collect();
                hilos
                    .into_iter()
                    .map(|h| h.join().unwrap().cancelled)
                    .sum::<usize>()
            })
        },
        || retenidos.iter_mut().for_each(Retenido::soltar),
    );
    assert!(medida.antes);
    assert_eq!(medida.valor, 32);
    retenidos.iter_mut().for_each(Retenido::soltar);
    hasta("salen de Loading", || {
        recursos.iter().all(|r| r.snapshot() == listo("viejo"))
    });
    drop(ocupado);
    banco.exigir_vacio();
}

/// Sin runtime ligado ni ventana, y con tareas sueltas sin recurso.
#[test]
fn p20_tareas_sueltas_de_submit() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let corrio = Arc::new(AtomicBool::new(false));
    let tareas: Vec<_> = (0..5)
        .map(|_| {
            let corrio = Arc::clone(&corrio);
            admitida(submit(&banco.session, TaskOptions::default(), move || {
                corrio.store(true, SeqCst);
                TaskOutcome::Completed
            }))
        })
        .collect();
    let informe = banco.session.close(TOPE);
    assert_eq!((informe.cancelled, informe.finished_in_time), (5, 5));
    assert_eq!(informe.pending_cleanup, 0);
    assert!(tareas.iter().all(|t| t.outcome() == cerrada()));
    drop(ocupado);
    banco.exigir_vacio();
    assert!(!corrio.load(SeqCst));
}

/// El dueño del recurso desapareció antes del cierre: no hay nada que publicar.
#[test]
fn p21_recurso_ya_destruido() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "tardía");
    drop(r);
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (0, 1));
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
}

/// El recurso se destruye con su cancelación decidida y sin publicar.
#[test]
fn p22_recurso_destruido_a_mitad_del_cierre() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let tarea = banco.cargar(&r, |_| panic!("no debe correr"));
    let puerta = banco.pausar(PausePoint::CloseDecided);
    thread::scope(|s| {
        let cierre = s.spawn(|| banco.session.close(TOPE));
        puerta.wait_reached();
        drop(r);
        puerta.release();
        let informe = cierre.join().unwrap();
        assert_eq!((informe.cancelled, informe.pending_cleanup), (1, 0));
    });
    assert_eq!(tarea.outcome(), cerrada());
    drop(ocupado);
}

/// Un recurso sin valor anterior vuelve a `Idle`, no a un `Loading` eterno.
#[test]
fn p23_sin_valor_anterior_vuelve_a_idle() {
    let banco = Banco::nuevo(1);
    let r = Texto::new_in(Arc::clone(&banco.hub));
    let (_tarea, _abrir) = banco.bloqueada(&r, "tardía");
    let mut retenido = Retenido::nuevo(&r);
    assert_eq!(banco.session.close(CERO).cancelled, 1);
    retenido.soltar();
    hasta("vuelve a Idle", || r.snapshot() == Idle);
}

/// El cambio llega a la interfaz: una notificación por recurso, al publicarse.
#[test]
fn p24_la_interfaz_se_entera_de_la_publicacion_diferida() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (_tarea, _abrir) = banco.bloqueada(&r, "tardía");
    banco.drenar();
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let _suscripcion = {
        let vistos = Arc::clone(&vistos);
        r.state()
            .subscribe(move |estado: &ResourceState<String, String>| {
                vistos.lock().unwrap().push(estado.clone());
            })
    };
    let despertares = Arc::new(AtomicUsize::new(0));
    let cuenta = Arc::clone(&despertares);
    banco.runtime.set_wake(Arc::new(move || {
        cuenta.fetch_add(1, SeqCst);
    }));
    let mut retenido = Retenido::nuevo(&r);
    assert_eq!(banco.session.close(CERO).still_running, 1);
    assert_eq!(despertares.load(SeqCst), 0, "todavía no cambió nada");
    retenido.soltar();
    hasta("despierta a la interfaz", || despertares.load(SeqCst) == 1);
    banco.drenar();
    assert_eq!(*vistos.lock().unwrap(), [listo("viejo")]);
}

/// Desmontar la página de una tarea ya cerrada no espera a su recurso.
#[test]
fn p25_desmontar_despues_de_cerrar_no_espera() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, _abrir) = banco.bloqueada(&r, "tardía");
    let mut retenido = Retenido::nuevo(&r);
    assert_eq!(banco.session.close(CERO).cancelled, 1);
    let medida = medir(
        "desmontar",
        || tarea.cancel_scope_dismounted(),
        || {
            retenido.soltar();
        },
    );
    assert!(medida.antes, "el desmontaje esperó al recurso retenido");
    assert!(!medida.valor);
}

/// `T: PartialEq` lento de la aplicación: es otra forma de retener el recurso.
#[test]
fn p26_un_partial_eq_trabado_no_retiene_el_cierre() {
    static TRABA: Mutex<()> = Mutex::new(());
    #[derive(Clone)]
    struct Lento(u8);
    impl PartialEq for Lento {
        fn eq(&self, otro: &Self) -> bool {
            drop(TRABA.lock().unwrap_or_else(PoisonError::into_inner));
            self.0 == otro.0
        }
    }
    let banco = Banco::nuevo(1);
    let r = Resource::<Lento, String>::new_in(Arc::clone(&banco.hub));
    assert!(r.start() && r.resolve(Lento(1)));
    let (abrir, orden) = mpsc::channel::<()>();
    let (arranco, espera) = mpsc::channel();
    admitida(
        r.load_cancellable_in(&banco.session, TaskOptions::default(), move |_| {
            let _ = arranco.send(());
            let _ = orden.recv();
            Ok(Lento(2))
        }),
    );
    espera.recv_timeout(TOPE).unwrap();
    r.state().set(ResourceState::Ready(Lento(3)));
    let mut traba = Some(TRABA.lock().unwrap_or_else(PoisonError::into_inner));
    let (entra, entrando) = mpsc::channel();
    let hilo = {
        let estado = r.state().clone();
        thread::spawn(move || {
            let _ = entra.send(());
            estado.set(ResourceState::Ready(Lento(4)));
        })
    };
    entrando.recv_timeout(TOPE).unwrap();
    let cerrar = {
        let sesion = banco.session.clone();
        let (tx, rx) = mpsc::channel();
        let hilo = thread::spawn(move || {
            let _ = tx.send(sesion.close(ms(20)));
        });
        let informe = rx.recv_timeout(BLOQUEO);
        drop(traba.take());
        hilo.join().unwrap();
        informe
    };
    hilo.join().unwrap();
    assert_eq!(cerrar.expect("esperó al `PartialEq`").still_running, 1);
    drop(abrir);
}

/// Un worker ya sacó la tarea de la cola cuando se cierra con su recurso retenido: no se
/// queda esperando al recurso para descartarla.
#[test]
fn p27_un_worker_no_espera_al_recurso_de_una_tarea_cerrada() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let puerta = banco.pausar(PausePoint::AfterDequeue);
    banco.cargar(&r, |_| panic!("no debe correr"));
    puerta.wait_reached();
    let mut retenido = Retenido::nuevo(&r);
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.finished_in_time), (1, 1));
    puerta.release();
    let otra = banco.executor.open_session();
    let otro = banco.con_valor("viejo");
    let siguiente = banco.cargar_en(&otra, &otro, |_| Ok("nueva".into()));
    let medida = medir(
        "el único worker sigue libre",
        || hasta("corre", || siguiente.is_finished()),
        || retenido.soltar(),
    );
    assert!(medida.antes, "el worker esperó al recurso retenido");
    assert_eq!(otro.snapshot(), listo("nueva"));
}

/// Nadie pudo publicar todavía (sin hilos auxiliares y con el worker ocupado): la
/// siguiente operación sobre el recurso lo hace antes que lo suyo.
#[test]
fn p28_la_siguiente_operacion_publica_primero() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let recursos: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
    let mut retenidos = Vec::new();
    for r in &recursos {
        banco.cargar(r, |_| panic!("no debe correr"));
        retenidos.push(Retenido::nuevo(r));
    }
    banco.executor.fail_helpers(true);
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.pending_cleanup), (4, 4));
    for retenido in &mut retenidos {
        retenido.soltar();
    }
    assert!(recursos.iter().all(Texto::is_loading), "nadie lo publicó");

    let [resolver, iniciar, cancelar, borrar] = &recursos[..] else {
        unreachable!()
    };
    assert!(!resolver.resolve("de nadie".into()), "ya no está cargando");
    assert_eq!(resolver.snapshot(), listo("viejo"));
    assert!(iniciar.start(), "la carga anterior no lo ocupa");
    assert!(iniciar.resolve("nueva".into()));
    assert!(!cancelar.cancel(), "no queda nada que cancelar");
    assert_eq!(cancelar.snapshot(), listo("viejo"));
    borrar.reset();
    assert_eq!(borrar.snapshot(), ResourceState::Idle);

    // Lo que quedó anotado para el worker ya no cambia nada.
    drop(ocupado);
    banco.exigir_vacio();
    hasta("el worker revisa lo anotado", || {
        lock(&banco.executor.pool.state).unpublished.is_empty()
    });
    assert_eq!(iniciar.snapshot(), listo("nueva"));
    assert_eq!(borrar.snapshot(), ResourceState::Idle);
    banco.executor.fail_helpers(false);
}

/// Quien cierra desde un destructor no espera a que termine ese mismo destructor.
#[test]
fn p29_no_se_espera_lo_que_destruye_el_propio_hilo() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let tarea = banco.cargar(&r, |_| panic!("no debe correr"));
    let registro = lock(&banco.executor.pool.state)
        .queue
        .front()
        .cloned()
        .expect("está en cola");
    assert_eq!(banco.session.close(ms(500)).pending_cleanup, 0);
    assert!(tarea.is_finished());
    let este = thread::current().id();
    let otro = thread::spawn(|| thread::current().id()).join().unwrap();
    let mut estado = lock(&banco.executor.pool.state);
    estado.destroying.push((este, registro.id()));
    assert!(!estado.keeps_captures(&registro, este));
    assert!(estado.keeps_captures(&registro, otro));
    estado.destroying.clear();
    drop(estado);
    drop(ocupado);
}
