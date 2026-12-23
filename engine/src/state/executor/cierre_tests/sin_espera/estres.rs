//! Muchos recursos, muchos ciclos: nada crece y todo se libera al soltar lo retenido.

use super::*;
use crate::state::cleanup;

/// Hilos de limpieza que puede haber en el proceso, pase lo que pase.
fn hilos_acotados() {
    let (publicar, destruir) = cleanup::threads();
    assert!(publicar <= 1 && destruir <= 2, "{publicar} y {destruir}");
}

/// De uno a mil recursos, hasta 32 con un escritor dentro. Se vacían y se sueltan desde el
/// hilo de interfaz.
#[test]
fn s01_de_uno_a_mil_recursos() {
    for n in [1, 10, 100, 1000] {
        let banco = Banco::crear(4, 1024);
        let vivos = Arc::new(AtomicUsize::new(0));
        let recursos: Vec<Caja> = (0..n)
            .map(|_| caja(&banco.hub, Valor::contado("A", &vivos)))
            .collect();
        let escritores: Vec<_> = recursos
            .iter()
            .take(32)
            .map(|r| Escritura::de(r.state(), ResourceState::Failed("tardío".into())))
            .collect();
        let nucleos: Vec<_> = recursos.iter().map(nucleo).collect();
        assert_eq!(
            vivos.load(SeqCst),
            n + escritores.len(),
            "más la copia de cada uno"
        );
        let m = medir(
            &format!("vaciar y soltar {n} recursos"),
            || {
                let _ui = act_as_ui_thread();
                for r in &recursos {
                    assert!(r.reset());
                    hilos_acotados();
                }
                drop(recursos);
            },
            || (),
        );
        assert!(m.antes);
        nucleos.iter().for_each(sin_nucleo);
        for escritor in escritores {
            assert!(!escritor.terminar());
        }
        hasta("no queda ningún valor", || vivos.load(SeqCst) == 0);
    }
}

/// Mil recursos que se crean, cargan y abandonan, uno de cada diez con un escritor.
#[test]
fn s02_mil_ciclos_de_creacion_y_abandono() {
    let banco = Banco::crear(4, 64);
    let vivos = Arc::new(AtomicUsize::new(0));
    let _ui = act_as_ui_thread();
    let mut maximo = 0;
    for ciclo in 0..1000 {
        let r = caja(&banco.hub, Valor::contado("A", &vivos));
        let tarea = {
            let captura = Valor::contado("captura", &vivos);
            admitida(
                r.load_cancellable_in(&banco.session, TaskOptions::default(), move |_| {
                    Ok(captura.clone())
                }),
            )
        };
        let nucleo = nucleo(&r);
        let escritor = (ciclo % 10 == 0)
            .then(|| Escritura::de(r.state(), ResourceState::Failed("tardío".into())));
        drop(r);
        hilos_acotados();
        maximo = maximo.max(vivos.load(SeqCst));
        if let Some(escritor) = escritor {
            escritor.terminar();
        }
        hasta("termina", || tarea.is_finished());
        sin_nucleo(&nucleo);
    }
    banco.drenar();
    hasta("no queda ningún valor", || vivos.load(SeqCst) == 0);
    banco.exigir_vacio();
    assert!(maximo < 200, "no se acumulan: {maximo}");
}

/// Mil cambios de cuenta sobre los mismos tres recursos, con restos de la anterior.
#[test]
fn s03_mil_cambios_de_cuenta() {
    let mut banco = Banco::crear(4, 64);
    let recursos: Vec<_> = (0..3).map(|_| banco.con_valor("nadie")).collect();
    for cambio in 0..1000 {
        let retenido = (cambio % 4 == 0)
            .then(|| Escritura::de(recursos[cambio % 3].state(), listo("anterior")));
        let informe = banco.session.close(CERO);
        assert_eq!(informe.still_running, 0);
        for r in &recursos {
            r.reset();
            assert_eq!(r.snapshot(), VACIO);
        }
        banco.session = banco.executor.open_session();
        let cuenta = format!("cuenta {cambio}");
        let cargas: Vec<_> = recursos
            .iter()
            .map(|r| {
                let cuenta = cuenta.clone();
                banco.cargar(r, move |_| Ok(cuenta))
            })
            .collect();
        for (r, carga) in recursos.iter().zip(&cargas) {
            hasta("carga", || carga.is_finished());
            assert_eq!(r.snapshot(), listo(&cuenta));
        }
        if let Some(retenido) = retenido {
            assert!(!retenido.terminar());
            assert_eq!(recursos[cambio % 3].snapshot(), listo(&cuenta));
        }
    }
    banco.exigir_vacio();
}

/// Ocho hilos vacían los mismos recursos mientras otros escriben y cargan.
#[test]
fn s04_limpiezas_simultaneas() {
    let banco = Banco::crear(4, 256);
    let recursos: Vec<_> = (0..8).map(|_| banco.con_valor("A")).collect();
    let retenidos: Vec<_> = recursos.iter().map(Retenido::nuevo).collect();
    let salida = Barrier::new(8);
    thread::scope(|s| {
        for hilo in 0..8 {
            let (recursos, salida, banco) = (&recursos, &salida, &banco);
            s.spawn(move || {
                salida.wait();
                for vuelta in 0..200 {
                    let r = &recursos[(hilo + vuelta) % 8];
                    match vuelta % 4 {
                        // Lo primero que hace cada uno: el resto espera a los escritores.
                        0 | 1 => drop(r.reset()),
                        2 => {
                            r.reset();
                            let _ = r.load_cancellable_in(
                                &banco.session,
                                TaskOptions::default(),
                                |_| Ok("B".into()),
                            );
                        }
                        _ => {
                            r.reset();
                            let _ = r.state().set(listo("a mano"));
                        }
                    }
                }
            });
        }
    });
    assert!(
        retenidos.iter().all(|r| !r.esta_suelto()),
        "nadie los esperó"
    );
    banco.exigir_vacio();
    for r in &recursos {
        r.reset();
        assert_eq!(r.snapshot(), VACIO);
    }
    drop(retenidos);
    recursos
        .iter()
        .for_each(|r| assert_eq!(r.snapshot(), VACIO));
}

/// Con capturas de destructor trabado pendientes, el pool se apaga sin esperarlas y sin
/// dejar hilos propios; al abrir las compuertas se completa todo.
#[test]
fn s05_limpiezas_pendientes_durante_el_apagado() {
    let banco = Banco::nuevo(1);
    let vivos = Arc::new(AtomicUsize::new(0));
    let hub = Arc::clone(&banco.hub);
    let compuertas: Vec<_> = (0..4)
        .map(|_| {
            let (puerta, _llego, abrir) = puerta(Cual::Destructor);
            let mut valor = Valor::con("A", &puerta);
            vivos.fetch_add(1, SeqCst);
            valor.vivos = Some(Arc::clone(&vivos));
            let r = caja(&hub, valor);
            puerta.armada.store(true, SeqCst);
            let _ui = act_as_ui_thread();
            drop(r);
            abrir
        })
        .collect();
    let m = medir(
        "apagar con cuatro destructores trabados",
        || banco.executor.shutdown(CERO),
        || (),
    );
    assert!(m.antes);
    assert_eq!(m.valor.still_running, 0);
    hilos_acotados();
    let inicio = Instant::now();
    drop(compuertas);
    hasta("se destruyen todos", || vivos.load(SeqCst) == 0);
    eprintln!(
        "MEDIDA\tcuatro destructores tras abrir\t{}\t-",
        inicio.elapsed().as_micros()
    );
}
