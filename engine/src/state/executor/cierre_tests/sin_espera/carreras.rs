//! Dos operaciones sobre el mismo recurso a la vez, muchas veces, con un escritor
//! anterior dentro y sin él. Se comprueba lo que vale gane quien gane.
//!
//! Puntos de linealización: `reset`, la sección en la que quita el recurso; una
//! publicación, su sección; cancelar, vencer, cerrar o soltar el último dueño, el momento
//! en que se decide el resultado de la tarea.

use super::*;

const VUELTAS: usize = 60;

/// Corre `a` y `b` a la vez y devuelve lo que dieron.
fn a_la_vez<A: Send, B: Send>(
    a: impl FnOnce() -> A + Send,
    b: impl FnOnce() -> B + Send,
) -> (A, B) {
    let salida = Barrier::new(2);
    thread::scope(|s| {
        let a = s.spawn(|| {
            salida.wait();
            a()
        });
        salida.wait();
        let b = b();
        (a.join().unwrap(), b)
    })
}

/// Cada vuelta con un recurso nuevo, y en las impares con un escritor de A dentro, que
/// termina después de `probar`.
fn vueltas(banco: &Banco, probar: impl Fn(&Texto, bool)) {
    for vuelta in 0..VUELTAS {
        let r = banco.con_valor("A");
        let retenido = (vuelta % 2 == 1).then(|| Retenido::nuevo(&r));
        probar(&r, retenido.is_some());
        drop(retenido);
    }
}

/// Lanza una carga que espera a que se le dé la salida.
fn en_vuelo(
    banco: &Banco,
    r: &Texto,
    resultado: Result<&'static str, &'static str>,
) -> (TaskHandle, Sender<()>) {
    let (arranco, espera) = mpsc::channel();
    let (abrir, orden) = mpsc::channel::<()>();
    let tarea = banco.cargar(r, move |_| {
        let _ = arranco.send(());
        let _ = orden.recv_timeout(TOPE);
        resultado.map(str::to_owned).map_err(str::to_owned)
    });
    espera.recv_timeout(TOPE).expect("corre");
    (tarea, abrir)
}

#[test]
fn k01_reset_contra_una_publicacion_con_exito_o_con_error() {
    let banco = Banco::nuevo(1);
    for resultado in [Ok("A tardío"), Err("error de A")] {
        for vuelta in 0..VUELTAS {
            let r = banco.con_valor("A");
            let (tarea, abrir) = en_vuelo(&banco, &r, resultado);
            let retenido = (vuelta % 2 == 1).then(|| Retenido::nuevo(&r));
            a_la_vez(|| drop(abrir), || r.reset());
            assert_ne!(r.snapshot(), ResourceState::Loading);
            hasta("retorna", || tarea.is_finished());
            // Antes del reset se borra; después no se admite.
            assert_eq!(r.snapshot_with_failure(), (VACIO, None));
            drop(retenido);
            assert_eq!(r.snapshot(), VACIO);
        }
    }
}

#[test]
fn k02_reset_contra_un_vencimiento() {
    let banco = Banco::simulado(1);
    for vuelta in 0..VUELTAS {
        let r = banco.con_valor("A");
        let opciones = TaskOptions {
            deadline: Some(Duration::from_secs(3600)),
        };
        let (tarea, abrir) = banco.bloqueada_con(&banco.session, &r, "A tardío", opciones);
        let retenido = (vuelta % 2 == 1).then(|| Retenido::nuevo(&r));
        let luego = Instant::now() + Duration::from_secs(7200);
        a_la_vez(|| banco.executor.timer().tick(luego, |_| ()), || r.reset());
        assert_eq!(
            r.snapshot_with_failure(),
            (VACIO, None),
            "sin TimedOut de A"
        );
        drop(retenido);
        drop(abrir);
        hasta("retorna", || tarea.is_finished());
        assert_eq!(r.snapshot_with_failure(), (VACIO, None));
        assert!(matches!(tarea.outcome(), Some(TaskOutcome::Cancelled(_))));
    }
}

#[test]
fn k03_reset_contra_cancel_y_contra_desmontaje() {
    let banco = Banco::nuevo(1);
    for desmontar in [false, true] {
        vueltas(&banco, |r, _| {
            let (tarea, abrir) = en_vuelo_sobre(&banco, r);
            let (aplico, reset) = a_la_vez(
                || {
                    if desmontar {
                        tarea.cancel_scope_dismounted()
                    } else {
                        tarea.cancel()
                    }
                },
                || r.reset(),
            );
            assert!(reset, "había un valor");
            assert_eq!(r.snapshot(), VACIO);
            let motivo = match (aplico, desmontar) {
                (true, true) => CancelReason::ScopeDismounted,
                _ => CancelReason::Explicit,
            };
            // Si el reset tenía el recurso, el desmontaje se publica enseguida.
            hasta("se ve el motivo", || {
                tarea.outcome() == interrumpida(motivo)
            });
            drop(abrir);
            hasta("retorna", || tarea.is_finished());
            assert_eq!(r.snapshot(), VACIO);
        });
    }
}

/// Como [`en_vuelo`], aunque haya un escritor dentro: lo quita primero, igual que B.
fn en_vuelo_sobre(banco: &Banco, r: &Texto) -> (TaskHandle, Sender<()>) {
    assert!(r.reset() && r.start() && r.resolve("A".into()));
    en_vuelo(banco, r, Ok("A tardío"))
}

/// La carga nueva o es posterior al reset, y publica, o anterior, y no deja nada.
#[test]
fn k04_reset_contra_una_carga_nueva() {
    let banco = Banco::nuevo(1);
    for _ in 0..VUELTAS {
        let r = banco.con_valor("A");
        let cargar =
            || r.load_cancellable_in(&banco.session, TaskOptions::default(), |_| Ok("B".into()));
        let (admision, _) = a_la_vez(cargar, || r.reset());
        let tarea = match admision {
            Admission::Accepted(tarea) | Admission::Replaced(tarea) => tarea,
            // El reset la retiró antes de llegar a la cola: no es un fallo del recurso.
            Admission::Rejected(_) => {
                assert_eq!(r.snapshot_with_failure(), (VACIO, None));
                continue;
            }
        };
        hasta("termina", || tarea.is_finished());
        match tarea.outcome() {
            // Completada antes del reset, que la borró, o después.
            Some(TaskOutcome::Completed) => {
                assert!([VACIO, listo("B")].contains(&r.snapshot()));
            }
            Some(TaskOutcome::Cancelled(_)) => assert_eq!(r.snapshot(), VACIO),
            otro => panic!("{otro:?}"),
        }
    }
}

#[test]
fn k05_reset_contra_el_cierre_de_la_sesion() {
    let banco = Banco::nuevo(1);
    vueltas(&banco, |r, _| {
        let sesion = banco.executor.open_session();
        assert!(r.reset() && r.start() && r.resolve("A".into()));
        let (tarea, abrir) = banco.bloqueada_en(&sesion, r, "A tardío");
        let (informe, _) = a_la_vez(|| sesion.close(CERO), || r.reset());
        assert_eq!(informe.still_running, 1);
        assert!(informe.cancelled <= 1);
        assert_eq!(r.snapshot(), VACIO);
        drop(abrir);
        hasta("retorna", || tarea.is_finished());
        assert_eq!(r.snapshot(), VACIO);
        let motivo = [CancelReason::Explicit, CancelReason::Shutdown][informe.cancelled];
        assert_eq!(tarea.outcome(), interrumpida(motivo));
    });
}

/// Otro hilo suelta su clon, y a veces era el último después del reset.
#[test]
fn k06_reset_contra_soltar_un_clon() {
    let banco = Banco::nuevo(1);
    vueltas(&banco, |r, _| {
        let (senal, clon) = (r.state().clone(), r.clone());
        a_la_vez(
            || drop(clon),
            || {
                r.reset();
            },
        );
        assert_eq!(senal.get(), VACIO);
        assert_eq!(r.share_internal().owner_drops(), 0);
    });
}

/// Quien escribe la señal a mano: si dice que aplicó, su valor estuvo; si dice que no, no
/// queda nada suyo.
#[test]
fn k07_reset_contra_una_escritura_directa() {
    let banco = Banco::nuevo(1);
    let mut aplicadas = 0;
    for _ in 0..VUELTAS * 5 {
        let r = banco.con_valor("A");
        let (visto, _sub) = escuchar(&r);
        banco.drenar();
        visto.lock().unwrap().clear();
        let (aplico, reset) = a_la_vez(|| r.state().set(listo("a mano")), || r.reset());
        assert!(reset);
        banco.drenar();
        let final_ = r.snapshot();
        assert!([VACIO, listo("a mano")].contains(&final_));
        assert!(aplico || final_ == VACIO, "dijo que no aplicó");
        assert_eq!(
            visto.lock().unwrap().last(),
            Some(&final_),
            "sin perder avisos"
        );
        aplicadas += usize::from(aplico);
    }
    assert!(aplicadas > 0);
}

#[test]
fn k08_reset_contra_un_vuelo_manual() {
    let banco = Banco::nuevo(1);
    for _ in 0..VUELTAS {
        let r = banco.con_valor("viejo");
        let vuelo = r.start_flight().unwrap();
        a_la_vez(|| vuelo.resolve("A".into()), || r.reset());
        assert_eq!(r.snapshot(), VACIO);
    }
}

/// El último dueño se suelta mientras la tarea publica, falla, vence o se cancela.
#[test]
fn k09_soltar_el_ultimo_contra_el_fin_de_su_tarea() {
    #[derive(Clone, Copy, Debug)]
    enum Fin {
        Publica,
        Vence,
        Cancela,
        Apaga,
    }
    for fin in [Fin::Publica, Fin::Vence, Fin::Cancela, Fin::Apaga] {
        let mut banco = Banco::simulado(1);
        for vuelta in 0..VUELTAS {
            let r = banco.con_valor("A");
            let opciones = TaskOptions {
                deadline: Some(Duration::from_secs(3600)),
            };
            let (tarea, abrir) = banco.bloqueada_con(&banco.session, &r, "tardío", opciones);
            let (senal, nucleo) = (r.state().clone(), nucleo(&r));
            // `cancel` sí espera al escritor.
            let retener = vuelta % 2 == 1 && !matches!(fin, Fin::Cancela);
            let retenido = retener.then(|| Retenido::nuevo(&r));
            let mut abrir = Some(abrir);
            let luego = Instant::now() + Duration::from_secs(7200);
            a_la_vez(
                || drop(r),
                || match fin {
                    Fin::Publica => drop(abrir.take()),
                    Fin::Vence => banco.executor.timer().tick(luego, |_| ()),
                    Fin::Cancela => drop(tarea.cancel()),
                    Fin::Apaga => drop(banco.session.close(CERO)),
                },
            );
            drop(retenido);
            drop(abrir);
            hasta("retorna", || tarea.is_finished());
            hasta("queda estable", || senal.get() != ResourceState::Loading);
            let publico = senal.get() == listo("tardío");
            assert!(publico || senal.get() == listo("A"), "{fin:?}");
            assert_eq!(
                publico,
                tarea.outcome() == Some(TaskOutcome::Completed),
                "{fin:?}: el resultado y el estado dicen lo mismo"
            );
            assert!(!publico || matches!(fin, Fin::Publica), "{fin:?}");
            sin_nucleo(&nucleo);
            if matches!(fin, Fin::Apaga) {
                banco.session = banco.executor.open_session();
            }
        }
    }
}

/// Dos hilos sueltan los dos últimos clones: el abandono se decide una vez.
#[test]
fn k10_soltar_los_dos_ultimos_clones() {
    let banco = Banco::nuevo(1);
    vueltas(&banco, |r, _| {
        let r = r.clone();
        let interno = r.share_internal();
        // El que sostiene `vueltas` más estos dos.
        let otro = r.clone();
        a_la_vez(|| drop(r), || drop(otro));
        assert_eq!((interno.owners(), interno.owner_drops()), (1, 0));
    });
    for _ in 0..VUELTAS {
        let r = banco.con_valor("A");
        let otro = r.clone();
        let interno = r.share_internal();
        a_la_vez(|| drop(r), || drop(otro));
        assert_eq!((interno.owners(), interno.owner_drops()), (0, 1));
    }
}

/// Dos sesiones comparten un recurso por error. Cerrar la de A con el recurso tomado no
/// toca la carga de B, y limpiar lo de A no deja pasar su respuesta.
#[test]
fn k11_dos_sesiones_con_el_mismo_recurso() {
    let banco = Banco::nuevo(2);
    let de_b = banco.executor.open_session();
    let r = banco.con_valor("A");
    let (de_a, abrir_a) = banco.bloqueada(&r, "A tardío");
    let retenido = Retenido::nuevo(&r);
    assert_eq!(banco.session.close(CERO).still_running, 1);
    assert!(r.reset());
    let cuenta_b = banco.cargar_en(&de_b, &r, |_| Ok("B".into()));
    drop(abrir_a);
    hasta("A retorna", || de_a.is_finished());
    drop(retenido);
    hasta("B carga", || cuenta_b.is_finished());
    assert_eq!(cuenta_b.outcome(), Some(TaskOutcome::Completed));
    assert_eq!(r.snapshot(), listo("B"));
}

/// Quedó pendiente publicar el desmontaje de A. Se completa cuando B ya está cargando el
/// mismo recurso, y no lo toca.
#[test]
fn k12_una_limpieza_anterior_que_termina_despues_de_la_carga_nueva() {
    let banco = Banco::nuevo(2);
    for _ in 0..VUELTAS {
        let r = banco.con_valor("A");
        let (de_a, abrir_a) = banco.bloqueada(&r, "A tardío");
        let retenido = Retenido::nuevo(&r);
        assert!(de_a.cancel_scope_dismounted());
        assert!(r.reset());
        let de_b = banco.cargar(&r, |_| Ok("B".into()));
        drop(retenido);
        assert_eq!(r.snapshot(), VACIO, "nada de A");
        drop(abrir_a);
        hasta("A retorna", || de_a.is_finished());
        hasta("B carga", || de_b.is_finished());
        assert_eq!(de_b.outcome(), Some(TaskOutcome::Completed));
        assert_eq!(r.snapshot(), listo("B"));
    }
}

/// Lo mismo con una carga manual de B, que ya está en `Loading` cuando se completa.
#[test]
fn k15_un_abandono_anterior_no_toca_el_loading_siguiente() {
    let banco = Banco::nuevo(2);
    for _ in 0..VUELTAS {
        let r = banco.con_valor("A");
        // Una en cola: al retirarse deja libre el recurso.
        let ocupados = banco.ocupar(2);
        let de_a = banco.cargar(&r, |_| panic!("no debe correr"));
        let retenido = Retenido::nuevo(&r);
        assert!(de_a.cancel_scope_dismounted());
        assert!(r.reset() && r.start(), "B empieza");
        drop(retenido);
        drop(ocupados);
        assert_eq!(r.snapshot(), ResourceState::Loading, "la carga de B sigue");
        assert!(r.resolve("B".into()));
        assert_eq!(r.snapshot(), listo("B"));
    }
}

/// Los cuatro workers ocupados por respuestas de A que no vuelven.
#[test]
fn k13_cambio_de_cuenta_con_los_cuatro_workers_ocupados() {
    let banco = Banco::nuevo(4);
    let de_a: Vec<_> = (0..4)
        .map(|_| {
            let r = banco.con_valor("A");
            let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
            let retenido = Retenido::nuevo(&r);
            (r, tarea, abrir, retenido)
        })
        .collect();
    let de_b = banco.executor.open_session();
    let m = medir(
        "cambio con todo ocupado y retenido",
        || {
            let informe = banco.session.close(CERO);
            for (r, ..) in &de_a {
                assert!(r.reset());
            }
            informe
        },
        || (),
    );
    assert!(m.antes);
    assert_eq!((m.valor.cancelled, m.valor.still_running), (4, 4));
    let cargas: Vec<_> = de_a
        .iter()
        .map(|(r, ..)| banco.cargar_en(&de_b, r, |_| Ok("B".into())))
        .collect();
    // Esperan a que vuelva la de A, que ocupa el recurso y el worker; nada suyo se ve.
    for (r, ..) in &de_a {
        assert_eq!(r.snapshot(), VACIO);
    }
    let recursos: Vec<_> = de_a
        .into_iter()
        .map(|(r, tarea, abrir, retenido)| {
            drop((abrir, retenido));
            hasta("A retorna", || tarea.is_finished());
            r
        })
        .collect();
    for (r, carga) in recursos.iter().zip(&cargas) {
        hasta("B carga", || carga.is_finished());
        assert_eq!(r.snapshot(), listo("B"));
    }
}

/// A, B, C, A… sobre el mismo recurso, cada cuenta con un escritor y una respuesta que no
/// terminan hasta más tarde.
#[test]
fn k14_cambios_repetidos_con_restos_de_cada_cuenta() {
    let banco = Banco::nuevo(4);
    let r = banco.con_valor("nadie");
    let mut escrituras = std::collections::VecDeque::new();
    let mut respuesta: Option<(TaskHandle, Sender<()>)> = None;
    for cambio in 0..300 {
        let cuenta = ["A", "B", "C"][cambio % 3];
        assert!(r.reset());
        assert_eq!(r.snapshot(), VACIO, "neutral entre cuentas");
        let propia = format!("{cuenta} {cambio}");
        let carga = {
            let propia = propia.clone();
            banco.cargar(&r, move |_| Ok(propia))
        };
        // La carga nueva corre cuando vuelve la anterior, que ya no publica.
        if let Some((tarea, abrir)) = respuesta.take() {
            drop(abrir);
            hasta("retorna", || tarea.is_finished());
            assert_eq!(tarea.outcome(), interrumpida(CancelReason::Explicit));
        }
        hasta("carga", || carga.is_finished());
        assert_eq!(r.snapshot(), listo(&propia));
        respuesta = Some(banco.bloqueada(&r, &format!("{propia} tardía")));
        escrituras.push_back(Escritura::de(
            r.state(),
            listo(&format!("{propia} escrita")),
        ));
        if escrituras.len() > 3 {
            let escritura = escrituras.pop_front().unwrap();
            assert!(!escritura.terminar(), "es de otra cuenta");
            assert_eq!(r.snapshot(), ResourceState::Loading);
        }
    }
    assert!(r.reset());
    drop(respuesta);
    for escritura in escrituras {
        assert!(!escritura.terminar());
    }
    assert_eq!(r.snapshot(), VACIO);
}
