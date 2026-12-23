//! Reproducciones del §5. Se escribieron contra el código final de 014-B2.3, donde
//! fallan: el cierre esperaba al recurso retenido o al destructor antes de mirar su
//! plazo. Usan solo lo que ya existía.

use super::*;

/// Una sesión con dos tareas corriendo; el recurso de la primera está retenido.
///
/// El orden de los campos es el de destrucción: primero se suelta todo.
struct Escena {
    retenido: Retenido,
    _compuertas: [mpsc::Sender<()>; 2],
    banco: Banco,
    a: Texto,
    b: Texto,
    tarea_a: TaskHandle,
    tarea_b: TaskHandle,
}

fn escena(solo: Duration) -> Escena {
    let banco = Banco::nuevo(2);
    let (a, b) = (banco.con_valor("vieja a"), banco.con_valor("vieja b"));
    let (tarea_a, abrir_a) = banco.bloqueada(&a, "tardía a");
    let (tarea_b, abrir_b) = banco.bloqueada(&b, "tardía b");
    Escena {
        retenido: Retenido::con(&a, solo),
        banco,
        a,
        b,
        tarea_a,
        tarea_b,
        _compuertas: [abrir_a, abrir_b],
    }
}

impl Escena {
    fn hasta_orden() -> Self {
        escena(Duration::from_secs(60))
    }

    /// El cierre retornó; el recurso sigue retenido. El otro ya se canceló.
    #[track_caller]
    fn exigir(&mut self, caso: &str, medida: &Medida<ShutdownReport>) {
        assert!(medida.antes, "{caso}: el cierre esperó al recurso retenido");
        assert_eq!(medida.valor.still_running, 2, "{caso}: siguen corriendo");
        assert_eq!(medida.valor.finished_in_time, 0, "{caso}");
        assert_eq!(medida.valor.cancelled, 2, "{caso}: canceladas las dos");
        assert_eq!(self.tarea_b.outcome(), cerrada(), "{caso}");
        assert_eq!(self.b.snapshot(), listo("vieja b"), "{caso}");
        // Al soltarlo, el recurso sale solo de `Loading`.
        self.retenido.soltar();
        hasta("se publica al soltarlo", || {
            self.a.snapshot() == listo("vieja a")
        });
        assert_eq!(self.tarea_a.outcome(), cerrada(), "{caso}");
        assert!(!self.tarea_a.is_finished(), "{caso}: su closure sigue vivo");
    }

    fn cerrar(mut self, caso: &str, plazo: Duration) -> Duration {
        let sesion = self.banco.session.clone();
        let medida = medir(caso, || sesion.close(plazo), || self.retenido.soltar());
        self.exigir(caso, &medida);
        medida.tardo
    }

    fn apagar(mut self, caso: &str, plazo: Duration) {
        let executor = self.banco.executor.clone();
        let medida = medir(caso, || executor.shutdown(plazo), || self.retenido.soltar());
        self.exigir(caso, &medida);
    }
}

/// El recurso se suelta solo a los `n` ms. Tiempo real: decide el orden entre el
/// retorno del cierre y la liberación, con un margen enorme salvo en el de 100 ms, que
/// solo se mide.
fn retenido_por(n: u64) {
    let escena = escena(ms(n));
    let sesion = escena.banco.session.clone();
    let retenido = &escena.retenido;
    let caso = format!("recurso {n} ms, close 10 ms");
    let (medida, tarde) = thread::scope(|s| {
        s.spawn(|| {
            let inicio = Instant::now();
            let informe = sesion.close(ms(10));
            let tarde = retenido.esta_suelto();
            eprintln!(
                "MEDIDA\t{caso}\t{}\t{}",
                inicio.elapsed().as_micros(),
                !tarde
            );
            (informe, tarde)
        })
        .join()
        .unwrap()
    });
    assert_eq!(medida.still_running, 2);
    assert!(n < 500 || !tarde, "{caso}: retornó después de liberarse");
}

#[test]
fn r01_recurso_retenido_100_ms() {
    retenido_por(100);
}

#[test]
fn r02_recurso_retenido_500_ms() {
    retenido_por(500);
}

#[test]
fn r03_recurso_retenido_2_s() {
    retenido_por(2000);
}

#[test]
fn r04_recurso_retenido_hasta_una_orden() {
    Escena::hasta_orden().cerrar("retenido hasta orden, close 200 ms", ms(200));
}

#[test]
fn r05_close_plazo_cero() {
    Escena::hasta_orden().cerrar("close 0", CERO);
}

#[test]
fn r06_close_10_ms() {
    Escena::hasta_orden().cerrar("close 10 ms", ms(10));
}

#[test]
fn r07_close_50_ms() {
    Escena::hasta_orden().cerrar("close 50 ms", ms(50));
}

#[test]
fn r08_close_100_ms() {
    // Un plazo que se usa entero: las tareas no retornan.
    let tardo = Escena::hasta_orden().cerrar("close 100 ms", ms(100));
    assert!(tardo >= ms(100), "espera a las tareas hasta su plazo");
}

#[test]
fn r09_close_detached() {
    let mut escena = Escena::hasta_orden();
    let sesion = escena.banco.session.clone();
    let (avisar, aviso) = mpsc::channel();
    let cerrar = || {
        sesion.close_detached(Box::new(move |fin| {
            let _ = avisar.send(fin);
        }))
    };
    let medida = medir("close_detached", cerrar, || escena.retenido.soltar());
    escena.exigir("close_detached", &medida);
    assert!(aviso.try_recv().is_err(), "quedan tareas activas");
    drop(escena._compuertas);
    assert_eq!(aviso.recv_timeout(TOPE).expect("aviso").residual, 2);
}

#[test]
fn r10_shutdown_plazo_cero() {
    Escena::hasta_orden().apagar("shutdown 0", CERO);
}

#[test]
fn r11_shutdown_10_ms() {
    Escena::hasta_orden().apagar("shutdown 10 ms", ms(10));
}

#[test]
fn r12_shutdown_100_ms() {
    Escena::hasta_orden().apagar("shutdown 100 ms", ms(100));
}

#[test]
fn r13_desde_el_hilo_de_ui() {
    let mut escena = Escena::hasta_orden();
    let sesion = escena.banco.session.clone();
    let runtime = &escena.banco.runtime;
    let cerrar = || {
        let _ligadura = runtime.bind_current_thread().expect("hilo de interfaz");
        sesion.close(CERO)
    };
    let medida = medir("desde el hilo de UI", cerrar, || escena.retenido.soltar());
    escena.exigir("desde el hilo de UI", &medida);
}

#[test]
fn r14_desde_un_worker() {
    let mut escena = Escena::hasta_orden();
    // Un tercer worker no hay: la tarea que cierra va en un pool con lugar.
    let banco = &escena.banco;
    let (sesion, otra) = (banco.session.clone(), banco.executor.open_session());
    drop(std::mem::replace(
        &mut escena._compuertas[1],
        mpsc::channel().0,
    ));
    hasta("un worker libre", || {
        banco.executor.counters().executing == 1
    });
    let (tx, rx) = mpsc::channel();
    let r = banco.con_valor("x");
    banco.cargar_en(&otra, &r, move |_| {
        let _ = tx.send(sesion.close(ms(20)));
        Ok("cerró".into())
    });
    let informe = rx.recv_timeout(BLOQUEO);
    eprintln!("MEDIDA\tdesde un worker\t-\t{}", informe.is_ok());
    escena.retenido.soltar();
    let informe = informe.expect("el cierre esperó al recurso retenido");
    assert_eq!((informe.cancelled, informe.still_running), (1, 1));
}

#[test]
fn r15_desde_la_propia_tarea() {
    let banco = Banco::nuevo(2);
    let (propio, ajeno) = (banco.con_valor("propio"), banco.con_valor("ajeno"));
    let (_tarea, _abrir) = banco.bloqueada(&ajeno, "tardía");
    let mut retenido = Retenido::nuevo(&ajeno);
    let (tx, rx) = mpsc::channel();
    let sesion = banco.session.clone();
    let tarea = banco.cargar(&propio, move |token| {
        let informe = sesion.close(ms(20));
        let _ = tx.send((informe, token.is_cancelled()));
        Ok("no debe verse".into())
    });
    let cierre = rx.recv_timeout(BLOQUEO);
    eprintln!("MEDIDA\tdesde la propia tarea\t-\t{}", cierre.is_ok());
    retenido.soltar();
    let (informe, cancelada) = cierre.expect("el cierre esperó al recurso retenido");
    assert!(cancelada, "la propia tarea también queda cancelada");
    assert_eq!((informe.cancelled, informe.still_running), (2, 2));
    hasta("termina", || tarea.is_finished());
    assert_eq!(propio.snapshot(), listo("propio"));
}

#[test]
fn r16_desde_un_callback() {
    let mut escena = Escena::hasta_orden();
    let sesion = escena.banco.session.clone();
    let disparo = crate::state::signal::Signal::new_in(0, Arc::clone(&escena.banco.hub));
    let (tx, rx) = mpsc::channel();
    let _suscripcion = disparo.subscribe(move |_| {
        let _ = tx.send(sesion.close(CERO));
    });
    disparo.set(1);
    let runtime = &escena.banco.runtime;
    let medida = medir(
        "desde un callback",
        move || {
            runtime.drain();
            rx.try_recv().expect("el callback cerró")
        },
        || escena.retenido.soltar(),
    );
    escena.exigir("desde un callback", &medida);
}

#[test]
fn r17_desde_un_destructor() {
    struct Cierra(SessionHandle, mpsc::Sender<ShutdownReport>);
    impl Drop for Cierra {
        fn drop(&mut self) {
            let _ = self.1.send(self.0.close(CERO));
        }
    }
    let mut escena = Escena::hasta_orden();
    let (tx, rx) = mpsc::channel();
    let cierra = Cierra(escena.banco.session.clone(), tx);
    let medida = medir(
        "desde un destructor",
        move || {
            drop(cierra);
            rx.try_recv().expect("el destructor cerró")
        },
        || escena.retenido.soltar(),
    );
    escena.exigir("desde un destructor", &medida);
}

#[test]
fn r18_desde_dos_hilos() {
    let mut escena = Escena::hasta_orden();
    let sesion = escena.banco.session.clone();
    let salida = Barrier::new(2);
    let cerrar = || {
        thread::scope(|s| {
            let cierre = || {
                salida.wait();
                sesion.close(ms(20))
            };
            let otro = s.spawn(cierre);
            [cierre(), otro.join().unwrap()]
        })
    };
    let medida = medir("desde dos hilos", cerrar, || escena.retenido.soltar());
    escena.retenido.soltar();
    assert!(medida.antes, "algún cierre esperó al recurso retenido");
    let [uno, otro] = &medida.valor;
    assert_eq!(uno.cancelled + otro.cancelled, 2, "cada una una sola vez");
    assert_eq!((uno.still_running, otro.still_running), (2, 2));
}

#[test]
fn r19_con_cuatro_workers_bloqueados() {
    let banco = Banco::nuevo(4);
    let recursos: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| banco.bloqueada(r, "tardía"))
        .collect();
    let mut retenidos: Vec<_> = recursos.iter().map(Retenido::nuevo).collect();
    let sesion = banco.session.clone();
    let medida = medir(
        "cuatro workers, close 10 ms",
        || sesion.close(ms(10)),
        || {
            retenidos.iter_mut().for_each(Retenido::soltar);
        },
    );
    retenidos.iter_mut().for_each(Retenido::soltar);
    assert!(medida.antes, "el cierre esperó a un recurso retenido");
    assert_eq!((medida.valor.cancelled, medida.valor.still_running), (4, 4));
    hasta("salen de Loading", || {
        recursos.iter().all(|r| r.snapshot() == listo("viejo"))
    });
    drop(tareas);
}

#[test]
fn r20_con_tareas_en_cola() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let recursos: Vec<_> = (0..8).map(|_| banco.con_valor("viejo")).collect();
    let corrieron = Arc::new(AtomicUsize::new(0));
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| {
            let corrieron = Arc::clone(&corrieron);
            banco.cargar(r, move |_| {
                corrieron.fetch_add(1, SeqCst);
                Ok("no debe correr".into())
            })
        })
        .collect();
    let mut retenido = Retenido::nuevo(&recursos[3]);
    let sesion = banco.session.clone();
    let medida = medir(
        "ocho en cola, close 10 ms",
        || sesion.close(ms(10)),
        || {
            retenido.soltar();
        },
    );
    assert!(medida.antes, "el cierre esperó al recurso retenido");
    assert_eq!(
        (medida.valor.cancelled, medida.valor.finished_in_time),
        (8, 8)
    );
    assert_eq!(medida.valor.still_running, 0);
    for (n, r) in recursos.iter().enumerate().filter(|(n, _)| *n != 3) {
        assert_eq!(r.snapshot(), listo("viejo"), "recurso {n}");
    }
    retenido.soltar();
    hasta("sale de Loading", || {
        recursos[3].snapshot() == listo("viejo")
    });
    drop(ocupado);
    hasta("terminan", || tareas.iter().all(TaskHandle::is_finished));
    banco.exigir_vacio();
    assert_eq!(corrieron.load(SeqCst), 0, "ninguna corrió");
}

// ───────────────────────── destructores ─────────────────────────

/// Capturado por una tarea en cola: su `Drop` espera una orden.
struct Trabado(mpsc::Receiver<()>);

impl Drop for Trabado {
    fn drop(&mut self) {
        let _ = self.0.recv_timeout(Duration::from_secs(60));
    }
}

fn con_destructor_trabado(caso: &str, cerrar: impl FnOnce(&Banco) -> ShutdownReport + Send) {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let (soltar, orden) = mpsc::channel();
    let trabado = Trabado(orden);
    banco.cargar(&r, move |_| {
        let _ = &trabado;
        Ok("no debe correr".into())
    });
    let mut soltar = Some(soltar);
    let medida = medir(caso, || cerrar(&banco), || drop(soltar.take()));
    drop(soltar);
    assert!(medida.antes, "{caso}: el cierre esperó al destructor");
    assert_eq!(
        medida.valor.cancelled,
        1 + usize::from(caso.starts_with("sh"))
    );
    assert_eq!(r.snapshot(), listo("viejo"));
    drop(ocupado);
}

#[test]
fn r21_destructor_trabado_en_close() {
    con_destructor_trabado("close 10 ms, destructor trabado", |b| {
        b.session.close(ms(10))
    });
}

#[test]
fn r22_destructor_trabado_en_close_detached() {
    con_destructor_trabado("detached, destructor trabado", |b| {
        b.session.close_detached(Box::new(|_| ()))
    });
}

#[test]
fn r23_destructor_trabado_en_shutdown() {
    con_destructor_trabado("shutdown 10 ms, destructor trabado", |b| {
        b.executor.shutdown(ms(10))
    });
}

#[test]
fn r24_varias_esperas_no_se_suman() {
    // Diez recursos retenidos 100 ms uno detrás de otro: antes, un segundo.
    let banco = Banco::crear(1, 16);
    let ocupado = banco.ocupar(1);
    let recursos: Vec<_> = (0..10).map(|_| banco.con_valor("viejo")).collect();
    for r in &recursos {
        banco.cargar(r, |_| Ok("no debe correr".into()));
    }
    let mut retenidos: Vec<_> = recursos.iter().map(Retenido::nuevo).collect();
    let sesion = banco.session.clone();
    let medida = medir(
        "diez retenidos, close 20 ms",
        || sesion.close(ms(20)),
        || {
            retenidos.iter_mut().for_each(Retenido::soltar);
        },
    );
    retenidos.iter_mut().for_each(Retenido::soltar);
    assert!(medida.antes, "el cierre esperó a los recursos retenidos");
    assert_eq!(medida.valor.cancelled, 10);
    drop(ocupado);
}

/// Activa en cola con otra carga pendiente detrás. El informe tiene que contar las dos,
/// sin importar en qué orden las recorra el cierre.
#[test]
fn r25_el_informe_cuenta_activa_y_pendiente() {
    for _ in 0..20 {
        let banco = Banco::nuevo(1);
        let ocupado = banco.ocupar(1);
        let recursos: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
        for r in recursos.iter().chain(&recursos) {
            banco.cargar(r, |_| Ok("no debe correr".into()));
        }
        let informe = banco.session.close(ms(500));
        assert_eq!(informe.cancelled, 8, "cuatro activas y cuatro pendientes");
        drop(ocupado);
    }
}

/// La aplicación escribió el estado a mano durante la carga: ya no hay `Loading` que
/// restaurar, pero la tarea sigue siendo de la sesión que se cierra.
#[test]
fn r26_una_tarea_sin_loading_propio_tambien_se_entera() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (arranco, espera) = mpsc::channel();
    let (seguir, orden) = mpsc::channel::<()>();
    let (tx, rx) = mpsc::channel();
    banco.cargar(&r, move |token| {
        let _ = arranco.send(());
        let _ = orden.recv();
        let _ = tx.send(token.is_cancelled());
        Ok("tardía".into())
    });
    espera.recv_timeout(TOPE).unwrap();
    r.state().set(listo("a mano"));
    let informe = banco.session.close(CERO);
    drop(seguir);
    assert!(
        rx.recv_timeout(TOPE).unwrap(),
        "ve la cancelación en su token"
    );
    assert_eq!(informe.cancelled, 1);
    assert_eq!(
        r.snapshot(),
        listo("a mano"),
        "lo escrito por la app se respeta"
    );
}

/// Un destructor que corre en un hilo del pool sin tarea propia apaga el pool: no puede
/// esperarse a sí mismo.
#[test]
fn r27_apagar_desde_un_destructor_en_el_pool() {
    struct Apaga(ExecutorHandle, mpsc::Sender<ShutdownReport>);
    impl Drop for Apaga {
        fn drop(&mut self) {
            let _ = self.1.send(self.0.shutdown(ms(1000)));
        }
    }
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("viejo");
    let (tx, rx) = mpsc::channel();
    let apaga = Apaga(banco.executor.clone(), tx);
    // Vence en cola con el worker ocupado: la destruye el hilo de limpieza.
    let opciones = TaskOptions {
        deadline: Some(ms(5)),
    };
    admitida(r.load_cancellable_in(&banco.session, opciones, move |_| {
        let _ = &apaga;
        Ok("no debe correr".into())
    }));
    hasta("vence", || r.failure().is_some());
    hasta("empieza el cierre", || banco.session.is_closed());
    drop(ocupado);
    let informe = rx.recv_timeout(TOPE).expect("retorna");
    eprintln!(
        "MEDIDA\tshutdown 1 s desde el hilo de limpieza\t{}\t-",
        informe.elapsed.as_micros()
    );
    assert_eq!(informe.still_running, 0);
    assert!(informe.elapsed < ms(900), "no se espera a sí mismo");
}
