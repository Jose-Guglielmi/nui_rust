//! Aislamiento entre vencimientos: locks retenidos, despertadores, destructores,
//! pánicos y rechazos (TAREA 014-B2.1).
//!
//! Cada prueba junta una operación problemática con otras independientes y exige
//! que las independientes no se enteren. Las compuertas se abren solas a los
//! [`TOPE`]: un defecto hace fallar la prueba, no la cuelga.

use super::*;

/// Límite de lo que tiene que ocurrir mientras lo problemático sigue trabado.
const PRONTO: Duration = Duration::from_secs(3);

/// `true` si ocurre dentro de [`PRONTO`].
fn pronto(mut condicion: impl FnMut() -> bool) -> bool {
    let limite = Instant::now() + PRONTO;
    while !condicion() {
        if Instant::now() >= limite {
            return false;
        }
        thread::yield_now();
    }
    true
}

/// Como `exigir_vacio`, con workers todavía ocupados.
fn sin_cola(banco: &Banco) {
    hasta("se sueltan las vencidas", || {
        banco.executor.counters().queued == 0 && banco.executor.trash() == 0
    });
}

fn vencio(r: &Texto) -> bool {
    r.failure() == Some(TaskFailure::TimedOut)
}

/// Un hilo de la aplicación detenido dentro de una escritura, con `L_write`
/// tomado. Se libera con [`Self::soltar`] o al soltarse.
struct Retenido {
    abrir: Option<mpsc::Sender<()>>,
    hilo: Option<thread::JoinHandle<()>>,
}

impl Retenido {
    /// `escribir` recibe la compuerta y debe pasar por ella con el lock tomado.
    fn con(escribir: impl FnOnce(Compuerta) + Send + 'static) -> Self {
        let (entro, espera) = mpsc::channel();
        let (abrir, abierta) = mpsc::channel::<()>();
        let compuerta = Compuerta(Arc::new((Mutex::new(entro), Mutex::new(abierta))));
        let hilo = thread::spawn(move || escribir(compuerta));
        espera.recv_timeout(TOPE).expect("la escritura empezó");
        Self {
            abrir: Some(abrir),
            hilo: Some(hilo),
        }
    }

    /// Reductor lento sobre el estado del recurso.
    fn reductor(r: &Texto) -> Self {
        let estado = r.state().clone();
        Self::con(move |compuerta| {
            let _ = estado.update(|_| compuerta.pasar());
        })
    }

    fn soltar(self) {}
}

impl Drop for Retenido {
    fn drop(&mut self) {
        drop(self.abrir.take());
        if let Some(hilo) = self.hilo.take() {
            let _ = hilo.join();
        }
    }
}

#[derive(Clone)]
struct Compuerta(Arc<Extremos>);

type Extremos = (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>);

impl Compuerta {
    fn pasar(&self) {
        let _ = self.0.0.lock().unwrap().send(());
        let _ = self.0.1.lock().unwrap().recv_timeout(TOPE);
    }
}

/// Valor cuyo `Drop`, `Clone` o `PartialEq` se detiene en una compuerta.
#[derive(Default)]
struct Lento {
    al_soltar: Option<Compuerta>,
    al_clonar: Option<Compuerta>,
    al_comparar: Option<Compuerta>,
}

impl Clone for Lento {
    fn clone(&self) -> Self {
        if let Some(compuerta) = &self.al_clonar {
            compuerta.pasar();
        }
        Self::default()
    }
}

impl PartialEq for Lento {
    fn eq(&self, otro: &Self) -> bool {
        if let Some(compuerta) = self.al_comparar.as_ref().or(otro.al_comparar.as_ref()) {
            compuerta.pasar();
        }
        true
    }
}

impl Drop for Lento {
    fn drop(&mut self) {
        if let Some(compuerta) = &self.al_soltar {
            compuerta.pasar();
        }
    }
}

/// Compuerta suelta: `(la pasa el valor, avisa que llegó, la abre)`.
fn compuerta() -> (Compuerta, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entro, espera) = mpsc::channel();
    let (abrir, abierta) = mpsc::channel();
    (
        Compuerta(Arc::new((Mutex::new(entro), Mutex::new(abierta)))),
        espera,
        abrir,
    )
}

fn que_se_traba_al_soltarse() -> (Lento, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (compuerta, llego, abrir) = compuerta();
    let mut lento = Lento::default();
    lento.al_soltar = Some(compuerta);
    (lento, llego, abrir)
}

impl Banco {
    /// Pasan las dos horas en otro hilo, que hace de temporizador: si se traba,
    /// la prueba sigue. Se une al soltarse.
    fn vencer_aparte(&self) -> Aparte {
        let executor = self.executor.clone();
        Aparte(Some(thread::spawn(move || {
            executor.tick(Instant::now() + 2 * HORA);
        })))
    }

    /// `n` recursos con una tarea en cola que vence en una hora.
    fn en_cola(&self, n: usize) -> Vec<(Texto, TaskHandle)> {
        (0..n)
            .map(|_| {
                let r = self.recurso();
                let h = self.cargar(&r, plazo(HORA), |_| Ok("a".into()));
                (r, h)
            })
            .collect()
    }
}

struct Aparte(Option<thread::JoinHandle<()>>);

impl Drop for Aparte {
    fn drop(&mut self) {
        if let Some(hilo) = self.0.take() {
            let _ = hilo.join();
        }
    }
}

// ───────────────────────── A. un recurso trabado ─────────────────────────

/// A vence primero y está trabado: B y C vencen igual, y A al liberarse.
#[track_caller]
fn aislado(banco: &Banco, a: &Texto, ha: &TaskHandle, retenido: Retenido) {
    let otros = banco.en_cola(2);
    let reloj = banco.vencer_aparte();
    let vencieron = pronto(|| otros.iter().all(|(r, h)| vencio(r) && h.is_finished()));
    // Lo de A no se inventa: su handle no se adelanta a su recurso.
    assert_eq!(ha.outcome(), None);
    assert_eq!(a.failure(), None);
    retenido.soltar();
    drop(reloj);
    assert!(vencieron, "los demás esperaron a A");
    // La misma pasada la retomó al liberarse.
    assert!(vencio(a));
    assert_eq!(ha.outcome(), vencida());
}

#[test]
fn un_reductor_lento_no_retrasa_a_otros_recursos() {
    let banco = Banco::simulado(1);
    let a = banco.recurso();
    let (ha, _abrir) = banco.bloqueada(&a, plazo(HORA), Ok("tarde"));
    let retenido = Retenido::reductor(&a);
    aislado(&banco, &a, &ha, retenido);
    assert_eq!(a.snapshot(), ResourceState::Idle);
}

#[test]
fn una_tarea_en_cola_de_un_recurso_trabado_tampoco_retrasa() {
    let banco = Banco::simulado(1);
    let _ocupados = banco.ocupar(1);
    let (a, ha) = banco.en_cola(1).pop().unwrap();
    let retenido = Retenido::reductor(&a);
    aislado(&banco, &a, &ha, retenido);
}

/// `PartialEq` y `Clone` de la aplicación también corren con `L_write` tomado.
#[test]
fn comparar_o_clonar_lento_no_retrasa_a_otros_recursos() {
    for al_comparar in [true, false] {
        let banco = Banco::simulado(1);
        // Con valor y una pendiente detrás de una cancelada: el estado es `Ready`,
        // así que escribirlo compara o clona el valor.
        let a = Resource::<Lento, String>::new_in(Arc::clone(&banco.hub));
        let (compuerta, llego, abrir) = compuerta();
        let mut valor = Lento::default();
        if !al_comparar {
            valor.al_clonar = Some(compuerta.clone());
        }
        assert!(a.start() && a.resolve(valor));
        let (arranco, corre) = mpsc::channel();
        let (retornar, sigue) = mpsc::channel::<()>();
        admitida(
            a.load_cancellable_in(&banco.session, sin_plazo(), move |_| {
                let _ = arranco.send(());
                let _ = sigue.recv();
                Err("cancelada".into())
            }),
        );
        corre.recv_timeout(TOPE).unwrap();
        assert!(a.cancel());
        let ha = admitida(
            a.load_cancellable_in(&banco.session, plazo(HORA), |_| Err("no corre".into())),
        );
        let estado = a.state().clone();
        let escritor = thread::spawn(move || {
            if al_comparar {
                let mut otro = Lento::default();
                otro.al_comparar = Some(compuerta);
                let _ = estado.set(ResourceState::Ready(otro));
            } else {
                let _ = estado.update(|_| ());
            }
        });
        llego.recv_timeout(TOPE).expect("la escritura se trabó");
        let otros = banco.en_cola(2);
        let reloj = banco.vencer_aparte();
        let vencieron = pronto(|| otros.iter().all(|(r, _)| vencio(r)));
        assert_eq!(ha.outcome(), None);
        drop(abrir);
        escritor.join().unwrap();
        drop(reloj);
        assert!(vencieron, "comparar={al_comparar}");
        banco.vencer();
        assert_eq!(ha.outcome(), vencida());
        assert_eq!(a.failure(), Some(TaskFailure::TimedOut));
        drop(retornar);
        banco.exigir_vacio();
    }
}

/// Con el hilo y el reloj verdaderos: nadie vuelve a llamar al temporizador, así
/// que A tiene que vencer por el aviso de quien soltó el lock.
#[test]
fn al_liberarse_el_recurso_vence_sin_que_nadie_lo_pida() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let a = banco.recurso();
    let ha = banco.cargar(&a, plazo(Duration::from_millis(300)), |_| Ok("a".into()));
    let retenido = Retenido::reductor(&a);
    let b = banco.recurso();
    banco.cargar(&b, plazo(Duration::from_millis(400)), |_| Ok("b".into()));
    let vencieron = pronto(|| vencio(&b));
    assert_eq!(ha.outcome(), None);
    retenido.soltar();
    assert!(vencieron);
    hasta("A vence al liberarse", || {
        vencio(&a) && ha.outcome() == vencida()
    });
}

#[test]
fn muchos_recursos_trabados_no_retrasan_a_uno_libre() {
    let banco = Banco::simulado(1);
    let _ocupados = banco.ocupar(1);
    let trabados = banco.en_cola(8);
    let retenidos: Vec<_> = trabados
        .iter()
        .map(|(r, _)| Retenido::reductor(r))
        .collect();
    let libre = banco.en_cola(1);
    let reloj = banco.vencer_aparte();
    let vencieron = pronto(|| vencio(&libre[0].0));
    drop(retenidos);
    drop(reloj);
    assert!(vencieron);
    banco.vencer();
    assert!(trabados.iter().all(|(r, h)| vencio(r) && h.is_finished()));
}

#[test]
fn un_recurso_trabado_de_una_sesion_no_retrasa_a_otra() {
    let banco = Banco::simulado(1);
    let a = banco.recurso();
    let (ha, _abrir) = banco.bloqueada(&a, plazo(HORA), Ok("cuenta A"));
    let otra = banco.executor.open_session();
    let b = banco.recurso();
    let hb = admitida(b.load_cancellable_in(&otra, plazo(HORA), |_| Ok("cuenta B".into())));
    let retenido = Retenido::reductor(&a);
    let reloj = banco.vencer_aparte();
    let vencieron = pronto(|| vencio(&b) && hb.is_finished());
    retenido.soltar();
    drop(reloj);
    assert!(vencieron);
    assert!(ha.outcome().is_none() || ha.outcome() == vencida());
}

#[test]
fn si_quien_retiene_entra_en_panico_el_recurso_vence_igual() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let a = banco.recurso();
    let ha = banco.cargar(&a, plazo(Duration::from_millis(200)), |_| Ok("a".into()));
    let estado = a.state().clone();
    let retenido = Retenido::con(move |compuerta| {
        let _ = estado.update(|_| {
            compuerta.pasar();
            panic!("reductor sintético");
        });
    });
    let b = banco.recurso();
    banco.cargar(&b, plazo(Duration::from_millis(250)), |_| Ok("b".into()));
    let vencieron = pronto(|| vencio(&b));
    retenido.soltar();
    assert!(vencieron);
    hasta("A vence", || vencio(&a) && ha.is_finished());
}

/// Vencida pero sin aplicar: ninguna operación posterior puede dar otro resultado
/// que contradiga al plazo o al `reset`.
#[test]
fn mientras_esta_trabado_nada_publica_un_resultado_tardio() {
    let banco = Banco::simulado(1);
    let a = banco.recurso();
    let (ha, abrir) = banco.bloqueada(&a, plazo(HORA), Ok("tarde"));
    let retenido = Retenido::reductor(&a);
    let reloj = banco.vencer_aparte();
    // El worker retorna con el plazo cumplido solo para el reloj simulado; lo que
    // importa es que nada de esto se ve antes de soltar el lock.
    assert_eq!(ha.outcome(), None);
    assert!(a.is_loading());
    retenido.soltar();
    drop(reloj);
    banco.vencer();
    assert_eq!(ha.outcome(), vencida());
    drop(abrir);
    hasta("retorna", || ha.is_finished());
    assert_eq!(
        a.snapshot_with_failure(),
        (ResourceState::Idle, Some(TaskFailure::TimedOut))
    );
}

#[test]
fn reset_de_un_recurso_trabado_gana_o_pierde_pero_no_mezcla() {
    for _ in 0..VUELTAS / 3 {
        let banco = Banco::simulado(1);
        let a = banco.con_valor("cuenta A");
        let (ha, _abrir) = banco.bloqueada(&a, plazo(HORA), Ok("tarde"));
        let retenido = Retenido::reductor(&a);
        let reloj = banco.vencer_aparte();
        let r = a.clone();
        let cierre = thread::spawn(move || r.reset());
        retenido.soltar();
        assert!(cierre.join().unwrap());
        drop(reloj);
        banco.vencer();
        assert_eq!(a.snapshot_with_failure(), (ResourceState::Idle, None));
        assert!(matches!(
            ha.outcome(),
            Some(TaskOutcome::Cancelled(
                Interrupted::DeadlineExceeded | Interrupted::Cancelled(CancelReason::Explicit)
            ))
        ));
        assert_eq!(banco.registrados(), 0);
    }
}

#[test]
fn cerrar_el_pool_con_un_recurso_trabado_no_deja_plazos() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let a = banco.recurso();
    let ha = banco.cargar(&a, plazo(Duration::from_millis(100)), |_| Ok("a".into()));
    let retenido = Retenido::reductor(&a);
    let b = banco.recurso();
    banco.cargar(&b, plazo(Duration::from_millis(150)), |_| Ok("b".into()));
    let vencieron = pronto(|| vencio(&b));
    let executor = banco.executor.clone();
    let cierre = thread::spawn(move || executor.shutdown(Duration::from_millis(50)));
    retenido.soltar();
    cierre.join().unwrap();
    assert!(vencieron);
    hasta("A tiene resultado", || ha.is_finished());
    assert_eq!(banco.registrados(), 0);
}

/// Un recurso que se escribe sin parar también termina venciendo.
#[test]
fn un_recurso_muy_escrito_vence_igual() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let a = banco.recurso();
    banco.cargar(&a, plazo(Duration::from_millis(30)), |_| Ok("a".into()));
    let fin = AtomicBool::new(false);
    let vencieron = thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !fin.load(SeqCst) {
                    let _ = a
                        .state()
                        .update(|_| (0..50).for_each(|_| thread::yield_now()));
                    (0..50).for_each(|_| thread::yield_now());
                }
            });
        }
        let vencieron = pronto(|| vencio(&a));
        fin.store(true, SeqCst);
        vencieron
    });
    assert!(vencieron);
}

/// Mientras espera a que se libere un recurso, el hilo duerme: no reintenta por
/// tiempo ni se queda girando.
#[test]
fn esperar_a_un_recurso_trabado_no_es_sondear() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let a = banco.recurso();
    banco.cargar(&a, plazo(Duration::from_millis(150)), |_| Ok("a".into()));
    let retenido = Retenido::reductor(&a);
    let temporizador = Arc::clone(banco.executor.timer());
    hasta("se aparta y duerme", || {
        temporizador.set_aside() == 1 && temporizador.is_asleep_forever()
    });
    let despertares = temporizador.wakeups();
    thread::sleep(Duration::from_millis(60));
    assert_eq!(temporizador.wakeups(), despertares);
    retenido.soltar();
    hasta("vence", || vencio(&a));
    // Un despertar por el aviso de quien soltó el lock.
    hasta("vuelve a dormir", || temporizador.is_asleep_forever());
    assert!(temporizador.wakeups() <= despertares + 2);
    assert_eq!(temporizador.armed(), 0);
}

#[test]
fn el_aviso_de_un_lock_ocupado_llega_una_vez_cuando_se_suelta() {
    let banco = Banco::simulado(1);
    let r = banco.recurso();
    let avisos = Arc::new(AtomicUsize::new(0));
    let aviso = || -> OnRelease {
        let avisos = Arc::clone(&avisos);
        Box::new(move || {
            avisos.fetch_add(1, SeqCst);
        })
    };
    // Libre: se obtiene sin anotar nada.
    drop(r.state().try_write_section(aviso).expect("está libre"));
    assert_eq!(avisos.load(SeqCst), 0);
    let retenido = Retenido::reductor(&r);
    assert!(r.state().try_write_section(aviso).is_none());
    assert!(r.state().try_write_section(aviso).is_none());
    assert_eq!(avisos.load(SeqCst), 0, "nadie lo soltó todavía");
    assert!(r.state().is_awaited());
    retenido.soltar();
    assert_eq!(avisos.load(SeqCst), 2, "uno por espera");
    assert!(
        !r.state().is_awaited(),
        "no se paga otra vez la tabla global"
    );
    r.state().set(listo("b"));
    assert_eq!(avisos.load(SeqCst), 2, "no se repiten");
}

/// Quien prueba el lock y quien lo suelta no se cruzan sin verse: o se obtiene la
/// sección, o llega el aviso. En cada vuelta hay una sola escritura: si el aviso se
/// perdiera, ninguna otra lo repondría.
#[test]
fn ningun_aviso_se_pierde_en_la_carrera_con_quien_suelta() {
    let r = Texto::new();
    let dentro = AtomicBool::new(false);
    thread::scope(|s| {
        let (turno, turnos) = mpsc::channel::<()>();
        let (escrito, dentro) = (r.state(), &dentro);
        s.spawn(move || {
            for () in turnos {
                let _ = escrito.update(|_| dentro.store(true, SeqCst));
            }
        });
        for vuelta in 0..10_000 {
            let (avisar, aviso) = mpsc::channel();
            turno.send(()).unwrap();
            while !dentro.swap(false, SeqCst) {
                std::hint::spin_loop();
            }
            // La escritura está terminando: soltará el lock antes, durante o después
            // de la anotación.
            let seccion = r.state().try_write_section(|| {
                Box::new(move || {
                    let _ = avisar.send(());
                })
            });
            if seccion.is_none() {
                assert!(aviso.recv_timeout(PRONTO).is_ok(), "vuelta {vuelta}");
            }
        }
    });
}

/// Cada intento sobre un recurso trabado no deja nada que limpiar: con el pool y la
/// limpieza ocupados, eso se acumularía sin tope.
#[test]
fn reintentar_una_apartada_no_acumula_basura() {
    let banco = Banco::simulado(1);
    let a = banco.recurso();
    let (h, _abrir) = banco.bloqueada(&a, plazo(HORA), Ok("a"));
    let retenido = Retenido::reductor(&a);
    let tarea = h.record_for_test();
    let clave = (tarea.deadline().unwrap(), tarea.id());
    for _ in 0..3 {
        let basura = banco
            .executor
            .timer()
            .expire_all(vec![(clave, Arc::downgrade(tarea))]);
        assert!(basura.iter().all(|(_, basura)| basura.is_empty()));
        assert_eq!(h.outcome(), None);
    }
    retenido.soltar();
    // La última referencia sí se destruye en otro hilo.
    let suelta = registro(Instant::now(), HORA);
    assert!(release(Arc::clone(&suelta)).is_none());
    assert!(release(suelta).is_some());
}

// ───────────────────────── B. el despertador ─────────────────────────

/// Recurso con su propio hub y despertador, que solo actúa una vez armado.
struct ConDespertador {
    r: Texto,
    runtime: StateRuntime,
    armado: Arc<AtomicBool>,
}

fn con_despertador(f: impl Fn() + Send + Sync + 'static) -> ConDespertador {
    let hub = Arc::new(ReactiveHub::new());
    let armado = Arc::new(AtomicBool::new(false));
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let activo = Arc::clone(&armado);
    runtime.set_wake(Arc::new(move || {
        if activo.load(SeqCst) {
            f();
        }
    }));
    ConDespertador {
        r: Texto::new_in(hub),
        runtime,
        armado,
    }
}

impl ConDespertador {
    /// Vacía la cola: la próxima publicación vuelve a llamar al despertador.
    fn armar(&self) {
        while self.runtime.drain() || self.runtime.has_pending() {}
        self.armado.store(true, SeqCst);
    }
}

#[test]
fn el_despertador_de_un_vencimiento_corre_en_el_hilo_de_plazos() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let hilos = Arc::new(Mutex::new(Vec::new()));
    let anotar = Arc::clone(&hilos);
    let a = con_despertador(move || {
        anotar
            .lock()
            .unwrap()
            .push(thread::current().name().unwrap_or("?").to_owned());
    });
    let h = banco.cargar(&a.r, plazo(Duration::from_millis(60)), |_| Ok("a".into()));
    a.armar();
    hasta("vence y avisa", || {
        h.is_finished() && !hilos.lock().unwrap().is_empty()
    });
    assert_eq!(*hilos.lock().unwrap(), ["nui-plazos"]);
}

/// Límite del contrato de `set_wake`: si se bloquea, los plazos posteriores
/// esperan. No se pierde ninguno.
#[test]
fn un_despertador_que_se_traba_atrasa_pero_no_pierde() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let (compuerta, llego, abrir) = compuerta();
    let a = con_despertador(move || compuerta.pasar());
    banco.cargar(&a.r, plazo(Duration::from_millis(60)), |_| Ok("a".into()));
    a.armar();
    llego.recv_timeout(TOPE).expect("se llamó al despertador");
    // El suyo ya está publicado: el aviso va después del estado.
    assert!(vencio(&a.r));
    let otros: Vec<_> = (0..3).map(|_| banco.recurso()).collect();
    for r in &otros {
        banco.cargar(r, plazo(CORTO), |_| Ok("b".into()));
    }
    drop(abrir);
    hasta("vencen al destrabarse", || otros.iter().all(vencio));
    assert!(!banco.executor.timer().is_broken());
}

#[test]
fn un_despertador_que_entra_en_panico_no_afecta_al_resto_del_lote() {
    for posicion in 0..3 {
        let banco = Banco::simulado(1);
        let _ocupados = banco.ocupar(1);
        let recursos: Vec<_> = (0..3)
            .map(|i| {
                con_despertador(move || {
                    if i == posicion {
                        panic!("despertador sintético");
                    }
                })
            })
            .collect();
        let handles: Vec<_> = recursos
            .iter()
            .map(|a| banco.cargar(&a.r, plazo(HORA), |_| Ok("a".into())))
            .collect();
        recursos.iter().for_each(ConDespertador::armar);
        banco.vencer();
        assert!(recursos.iter().all(|a| vencio(&a.r)), "{posicion}");
        assert!(handles.iter().all(TaskHandle::is_finished));
        // La notificación quedó en la cola: la interfaz la recibe al drenar.
        assert!(recursos.iter().all(|a| a.runtime.has_pending()));
    }
}

#[test]
fn un_panico_del_despertador_no_suelta_capturas_en_el_hilo_de_plazos() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let a = con_despertador(|| panic!("despertador sintético"));
    let (testigo, soltado) = testigo();
    banco.cargar(&a.r, plazo(Duration::from_millis(60)), move |_| {
        drop(testigo);
        Ok("a".into())
    });
    a.armar();
    hasta("se suelta", || !soltado.lock().unwrap().is_empty());
    assert_ne!(*soltado.lock().unwrap(), ["nui-plazos"]);
}

/// La pendiente se promueve en el worker que retorna; publicar su `Loading` llama
/// al despertador.
#[test]
fn un_panico_del_despertador_no_pierde_la_promocion_ni_al_worker() {
    let banco = Banco::simulado(1);
    let a = con_despertador(|| panic!("despertador sintético"));
    let (_h, abrir) = banco.bloqueada(&a.r, sin_plazo(), Ok("cancelada"));
    assert!(a.r.cancel());
    let siguiente = banco.cargar(&a.r, sin_plazo(), |_| Ok("siguiente".into()));
    a.armar();
    drop(abrir);
    let termino = pronto(|| siguiente.is_finished());
    assert!(termino, "la pendiente no se perdió: {:?}", a.r.snapshot());
    assert_eq!(a.r.snapshot(), listo("siguiente"));
    banco.exigir_vacio();
    assert_eq!(banco.executor.counters().live_workers, 1);
}

/// Un despertador que pide trabajo nuevo desde el hilo de plazos no lo traba.
#[test]
fn el_despertador_puede_iniciar_otra_operacion_y_vencer_otra() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let (nueva, inmediata) = (banco.recurso(), banco.recurso());
    let sesion = banco.session.clone();
    let (n, i) = (nueva.clone(), inmediata.clone());
    let una = AtomicBool::new(false);
    let a = con_despertador(move || {
        if una.swap(true, SeqCst) {
            return;
        }
        let _ = n.load_cancellable_in(&sesion, plazo(CORTO), |_| Ok("n".into()));
        let _ = i.load_cancellable_in(&sesion, plazo(Duration::ZERO), |_| Ok("i".into()));
        // Leer y escribir otras señales tampoco se traba.
        let _ = n.snapshot();
    });
    banco.cargar(&a.r, plazo(Duration::from_millis(60)), |_| Ok("a".into()));
    a.armar();
    hasta("vencen las tres", || {
        vencio(&a.r) && vencio(&nueva) && vencio(&inmediata)
    });
    assert!(!banco.executor.timer().is_broken());
}

#[test]
fn despues_de_un_panico_del_despertador_la_interfaz_sigue_recibiendo() {
    let banco = Banco::simulado(1);
    let _ocupados = banco.ocupar(1);
    let veces = Arc::new(AtomicUsize::new(0));
    let cuenta = Arc::clone(&veces);
    let a = con_despertador(move || {
        if cuenta.fetch_add(1, SeqCst) == 0 {
            panic!("despertador sintético");
        }
    });
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let anotar = Arc::clone(&vistos);
    let _sub = a.r.state().subscribe(move |e| {
        anotar.lock().unwrap().push(format!("{e:?}"));
    });
    for esperado in [1, 2] {
        banco.cargar(&a.r, plazo(HORA), |_| Ok("a".into()));
        a.armar();
        vistos.lock().unwrap().clear();
        banco.vencer();
        a.armar();
        assert_eq!(*vistos.lock().unwrap(), ["Idle"]);
        assert_eq!(veces.load(SeqCst), esperado);
        sin_cola(&banco);
        a.armado.store(false, SeqCst);
    }
}

// ───────────────────────── C. destructores ─────────────────────────

/// Escenario obligatorio: los cuatro workers bloqueados y un destructor trabado.
#[test]
fn con_todo_trabado_los_plazos_siguen_y_la_capacidad_vuelve() {
    const COLA: usize = 16;
    let banco = Banco::crear(4, COLA);
    let ocupados = banco.ocupar(4);
    let (lento, llego, abrir) = que_se_traba_al_soltarse();
    let primero = banco.recurso();
    banco.cargar(&primero, plazo(CORTO), move |_| {
        drop(lento);
        Ok("a".into())
    });
    llego.recv_timeout(TOPE).expect("el destructor empezó");
    let mut vencidas = 0;
    loop {
        let r = banco.recurso();
        match banco.intentar(&r, plazo(CORTO), |_| Ok("a".into())) {
            Admission::Rejected(motivo) => {
                assert_eq!(motivo, RejectReason::QueueFull);
                break;
            }
            _ => hasta("vence igual", || vencio(&r)),
        }
        vencidas += 1;
        // La basura está acotada por la cola: cada captura ocupa su unidad.
        assert!(banco.executor.trash() <= COLA);
    }
    // La que se está destruyendo ya devolvió la suya.
    assert_eq!(vencidas, COLA);
    assert_eq!(banco.executor.helper_threads(), 2);
    drop(abrir);
    hasta("vuelve la capacidad", || {
        banco.executor.counters().queued == 0
    });
    assert_eq!(banco.executor.trash(), 0);
    drop(ocupados);
    let r = banco.recurso();
    let h = banco.cargar(&r, plazo(HORA), |_| Ok("b".into()));
    hasta("el pool atiende", || h.is_finished());
    assert_eq!(r.snapshot(), listo("b"));
}

/// Vencen ocho juntas y la primera traba su destructor: con workers libres, las
/// otras siete devuelven su lugar en la cola.
#[test]
fn un_destructor_trabado_no_retiene_la_capacidad_de_las_demas() {
    let banco = Banco::simulado(4);
    let ocupados = banco.ocupar(4);
    let (lento, llego, abrir) = que_se_traba_al_soltarse();
    let primera = banco.recurso();
    banco.cargar(&primera, plazo(HORA), move |_| {
        drop(lento);
        Ok("a".into())
    });
    let _otras = banco.en_cola(7);
    banco.vencer();
    llego.recv_timeout(TOPE).expect("el destructor empezó");
    drop(ocupados);
    let vuelven = pronto(|| banco.executor.counters().queued == 0);
    let quedan = banco.executor.counters().queued;
    drop(abrir);
    assert!(vuelven, "retenidas: {quedan}");
    banco.exigir_vacio();
}

/// Un solo worker libre: si se traba con lo primero, lo segundo no queda sin
/// quien lo destruya.
#[test]
fn si_el_worker_libre_se_traba_otro_hilo_sigue_limpiando() {
    let banco = Banco::simulado(3);
    let (uno, dos) = (banco.recurso(), banco.recurso());
    let (_h1, _abrir1) = banco.bloqueada(&uno, sin_plazo(), Ok("a"));
    let (_h2, _abrir2) = banco.bloqueada(&dos, sin_plazo(), Ok("a"));
    let (lento, llego, abrir) = que_se_traba_al_soltarse();
    let (testigo, soltado) = testigo();
    // Pendientes: vencen sin haber necesitado un worker.
    banco.cargar(&uno, plazo(HORA), move |_| {
        drop(lento);
        Ok("b".into())
    });
    banco.cargar(&dos, plazo(HORA), move |_| {
        drop(testigo);
        Ok("b".into())
    });
    hasta("queda un worker libre", || {
        banco.executor.idle_workers() == 1
    });
    banco.vencer();
    llego.recv_timeout(TOPE).expect("el destructor empezó");
    let limpio = pronto(|| !soltado.lock().unwrap().is_empty());
    drop(abrir);
    assert!(limpio);
}

#[test]
fn cerrar_con_un_destructor_trabado_respeta_el_limite() {
    let banco = Banco::real(1);
    let ocupados = banco.ocupar(1);
    let (lento, llego, abrir) = que_se_traba_al_soltarse();
    let primero = banco.recurso();
    banco.cargar(&primero, plazo(CORTO), move |_| {
        drop(lento);
        Ok("a".into())
    });
    llego.recv_timeout(TOPE).expect("el destructor empezó");
    drop(ocupados);
    let antes = Instant::now();
    banco.executor.shutdown(Duration::from_millis(40));
    assert!(antes.elapsed() < TOPE / 2);
    assert_eq!(banco.executor.helper_threads(), 1, "el hilo trabado sigue");
    drop(abrir);
    hasta("termina al destrabarse", || {
        banco.executor.helper_threads() == 0
    });
}

#[test]
fn un_destructor_con_panico_no_mata_al_hilo_de_limpieza() {
    struct Explota;
    impl Drop for Explota {
        fn drop(&mut self) {
            // El propio pánico lleva un valor que también explota.
            std::panic::panic_any(Carga);
        }
    }
    struct Carga;
    impl Drop for Carga {
        fn drop(&mut self) {
            if !thread::panicking() {
                panic!("la carga del pánico también falla");
            }
        }
    }
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    for _ in 0..3 {
        let r = banco.recurso();
        let bomba = Explota;
        let h = banco.cargar(&r, plazo(CORTO), move |_| {
            std::mem::forget(bomba);
            Ok("a".into())
        });
        hasta("vence y se limpia", || {
            h.is_finished() && banco.executor.counters().queued == 0
        });
        assert!(vencio(&r));
    }
    assert_eq!(banco.executor.helper_threads(), 2);
}

#[test]
fn un_hilo_de_limpieza_que_no_se_pudo_crear_se_vuelve_a_intentar() {
    let banco = Banco::real(1);
    let previa = banco.cargar(&banco.recurso(), plazo(HORA), |_| Ok("a".into()));
    hasta("termina", || previa.is_finished());
    let _ocupados = banco.ocupar(1);
    banco.executor.fail_helpers(true);
    let (una, otra) = (banco.recurso(), banco.recurso());
    let h = banco.cargar(&una, plazo(CORTO), |_| Ok("a".into()));
    hasta("vence y queda para después", || {
        h.is_finished() && banco.executor.trash() > 0
    });
    assert_eq!(banco.executor.helper_threads(), 1);
    banco.executor.fail_helpers(false);
    banco.cargar(&otra, plazo(CORTO), |_| Ok("a".into()));
    hasta("se limpia todo", || banco.executor.counters().queued == 0);
    assert_eq!(banco.executor.helper_threads(), 2);
}

#[test]
fn cien_rondas_de_vencimientos_no_suman_hilos() {
    let banco = Banco::real(2);
    let _ocupados = banco.ocupar(2);
    for _ in 0..100 {
        let r = banco.recurso();
        let h = banco.cargar(&r, plazo(Duration::from_millis(1)), |_| Ok("a".into()));
        hasta("vence", || h.is_finished());
        assert!(banco.executor.helper_threads() <= 2);
    }
}

// ───────────────────────── D. pánicos internos ─────────────────────────

/// Un fallo del motor justo antes de aplicar el vencimiento de una tarea, en cada
/// posición del lote. Todas vencen, incluida la que falló.
#[test]
fn un_panico_antes_de_aplicar_no_pierde_a_ninguna_del_lote() {
    for posicion in 0..3 {
        let banco = Banco::simulado(1);
        let _ocupados = banco.ocupar(1);
        let tareas = banco.en_cola(3);
        tareas[posicion].1.record_for_test().inject_expiry_panics(1);
        banco.vencer();
        for (i, (r, h)) in tareas.iter().enumerate() {
            assert!(vencio(r), "panico en {posicion}, perdida {i}");
            assert_eq!(h.outcome(), vencida());
        }
        assert_eq!(banco.registrados(), 0);
    }
}

#[test]
fn varios_panicos_seguidos_en_una_tarea_no_afectan_a_las_demas() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    let mala = banco.recurso();
    let h = banco.cargar(&mala, plazo(Duration::from_millis(40)), |_| Ok("a".into()));
    h.record_for_test().inject_expiry_panics(2);
    let buenas: Vec<_> = (0..4).map(|_| banco.recurso()).collect();
    for r in &buenas {
        banco.cargar(r, plazo(Duration::from_millis(40)), |_| Ok("a".into()));
    }
    hasta("vencen las demás", || buenas.iter().all(vencio));
    assert!(pronto(|| vencio(&mala)), "la que falló quedó en Loading");
    // Y el servicio acepta plazos nuevos.
    let otra = banco.recurso();
    banco.cargar(&otra, plazo(CORTO), |_| Ok("a".into()));
    hasta("vence", || vencio(&otra));
}

/// Los reinicios se cuentan seguidos: fallos sueltos a lo largo de la vida de la
/// aplicación no dejan fuera de servicio al temporizador.
#[test]
fn fallos_aislados_no_dejan_al_temporizador_fuera_de_servicio() {
    let banco = Banco::real(1);
    let _ocupados = banco.ocupar(1);
    for ronda in 0..8 {
        banco.executor.timer().inject_panics(1);
        let r = banco.recurso();
        let admision = banco.intentar(&r, plazo(CORTO), |_| Ok("a".into()));
        assert!(
            !matches!(admision, Admission::Rejected(_)),
            "ronda {ronda}: {admision:?}"
        );
        hasta("vence", || vencio(&r));
    }
    assert!(!banco.executor.timer().is_broken());
}

/// Al quedar fuera de servicio, un recurso trabado no retiene el resultado de los
/// demás, y recibe el suyo al liberarse.
#[test]
fn fuera_de_servicio_con_un_recurso_trabado_todos_tienen_resultado() {
    let banco = Banco::real(1);
    let a = banco.recurso();
    let (ha, _abrir) = banco.bloqueada(&a, plazo(HORA), Ok("a"));
    let otros = banco.en_cola(3);
    let retenido = Retenido::reductor(&a);
    banco.executor.timer().inject_panics(usize::MAX);
    let vencieron = pronto(|| otros.iter().all(|(r, _)| vencio(r)));
    let roto = banco.executor.timer().is_broken();
    retenido.soltar();
    assert!(roto && vencieron);
    hasta("A también", || vencio(&a) && ha.outcome() == vencida());
    let admision = banco.intentar(&banco.recurso(), plazo(HORA), |_| Ok("a".into()));
    assert!(matches!(
        admision,
        Admission::Rejected(RejectReason::ExecutorUnavailable)
    ));
}

/// Igual, pero el recurso ya estaba apartado cuando el servicio falla.
#[test]
fn una_apartada_no_se_pierde_si_el_temporizador_falla() {
    for roto in [false, true] {
        let banco = Banco::real(1);
        let _ocupados = banco.ocupar(1);
        let a = banco.recurso();
        let ha = banco.cargar(&a, plazo(Duration::from_millis(150)), |_| Ok("a".into()));
        let retenido = Retenido::reductor(&a);
        let temporizador = Arc::clone(banco.executor.timer());
        hasta("se aparta", || temporizador.set_aside() == 1);
        temporizador.inject_panics(if roto { usize::MAX } else { 1 });
        // Con el servicio en pie vuelve a apartarse; roto, el hilo la espera.
        hasta("falló", || {
            if roto {
                temporizador.is_broken()
            } else {
                temporizador.pending_panics() == 0 && temporizador.is_asleep_forever()
            }
        });
        assert_eq!(ha.outcome(), None);
        retenido.soltar();
        hasta("vence", || vencio(&a) && ha.outcome() == vencida());
        assert_eq!(temporizador.is_broken(), roto);
    }
}

/// Más tareas que un lote, con varias que fallan repartidas.
#[test]
fn un_lote_parcial_con_fallos_se_completa() {
    let banco = Banco::crear(1, 200);
    let _ocupados = banco.ocupar(1);
    let tareas: Vec<_> = (0..150)
        .map(|i| {
            let r = banco.recurso();
            let h = banco.cargar(&r, plazo(Duration::from_millis(80)), |_| Ok("a".into()));
            if i % 40 == 0 {
                h.record_for_test().inject_expiry_panics(1);
            }
            (r, h)
        })
        .collect();
    hasta("vencen las 150", || {
        tareas
            .iter()
            .all(|(r, h)| vencio(r) && h.outcome() == vencida())
    });
    assert!(!banco.executor.timer().is_broken());
    sin_cola(&banco);
}

/// Un fallo al entregar la basura no se lleva a las tareas de los lotes siguientes.
#[test]
fn un_panico_al_entregar_la_basura_no_detiene_el_servicio() {
    let temporizador = DeadlineTimer::new();
    let entregas = Arc::new(AtomicUsize::new(0));
    let (t, suma) = (Arc::clone(&temporizador), Arc::clone(&entregas));
    let mut hilo = None;
    temporizador
        .ensure_running(|| {
            hilo = Some(thread::spawn(move || {
                t.run(|_| {
                    suma.fetch_add(1, SeqCst);
                    panic!("entrega sintética");
                });
            }));
            Ok::<(), ()>(())
        })
        .unwrap();
    // Más fallos que los que se toleran seguidos: aquí cada uno atendió algo.
    for _ in 0..2 * MAX_RESTARTS {
        let tarea = registro(Instant::now(), Duration::from_millis(1));
        temporizador.arm(&tarea);
        hasta("vence", || tarea.is_finished());
    }
    hasta("se entregaron todas", || {
        entregas.load(SeqCst) == 2 * MAX_RESTARTS
    });
    // Varios lotes ya vencidos: entre un fallo y otro el hilo no llega a dormir.
    let ahora = Instant::now();
    let muchas: Vec<_> = (0..BATCH * (MAX_RESTARTS + 3))
        .map(|_| registro(ahora, Duration::from_millis(60)))
        .collect();
    for tarea in &muchas {
        temporizador.arm(tarea);
    }
    hasta("vencen todos los lotes", || {
        muchas.iter().all(|tarea| tarea.is_finished())
    });
    assert!(!temporizador.is_broken());
    temporizador.close();
    hilo.unwrap().join().unwrap();
}

/// Una tarea que falla siempre no gira ni arrastra a las demás. Se resuelve cuando
/// retorna su worker, que vuelve a mirar el reloj.
#[test]
fn una_tarea_que_nunca_se_puede_vencer_queda_para_su_worker() {
    let banco = Banco::simulado(1);
    let mala = banco.recurso();
    let (h, abrir) = banco.bloqueada(&mala, plazo(HORA), Ok("a"));
    let buenas = banco.en_cola(2);
    h.record_for_test().inject_expiry_panics(MAX_ATTEMPTS);
    let reloj = banco.vencer_aparte();
    hasta("vencen las demás", || {
        buenas.iter().all(|(r, _)| vencio(r))
    });
    assert_eq!((h.outcome(), mala.is_loading()), (None, true));
    assert_eq!(banco.executor.timer().set_aside(), 1);
    drop(abrir);
    hasta("retorna", || h.is_finished());
    assert!(!mala.is_loading());
    drop(reloj);
    assert_eq!(banco.registrados(), 0);
}

// ───────────────────────── E. rechazos ─────────────────────────

type Ocupado = (Texto, TaskHandle, mpsc::Sender<()>);

/// Banco con la cola llena: toda admisión se rechaza con `QueueFull`.
fn saturado() -> (Banco, Vec<Ocupado>, Texto) {
    let banco = Banco::crear(1, 1);
    let ocupados = banco.ocupar(1);
    let relleno = banco.recurso();
    banco.cargar(&relleno, sin_plazo(), |_| Ok("a".into()));
    banco.drenar();
    (banco, ocupados, relleno)
}

fn contar(r: &Texto) -> (crate::state::Subscription, Arc<AtomicUsize>) {
    let avisos = Arc::new(AtomicUsize::new(0));
    let suma = Arc::clone(&avisos);
    let sub = r.state().subscribe(move |_| {
        suma.fetch_add(1, SeqCst);
    });
    (sub, avisos)
}

/// Con una carga en curso el rechazo no cambia nada: ni estado, ni causa, ni
/// versión.
#[test]
fn un_rechazo_durante_una_carga_no_avisa() {
    let (banco, ocupados, _relleno) = saturado();
    let r = &ocupados[0].0;
    let (_sub, avisos) = contar(r);
    let version = r.state().version();
    let _ = banco.intentar(r, sin_plazo(), |_| Ok("b".into()));
    banco.drenar();
    assert_eq!(
        r.snapshot_with_failure(),
        (ResourceState::Loading, None),
        "la carga en curso sigue explicando el recurso"
    );
    assert_eq!((avisos.load(SeqCst), r.state().version()), (0, version));
}

#[test]
fn un_rechazo_repetido_e_identico_avisa_una_sola_vez() {
    let (banco, _ocupados, _relleno) = saturado();
    let r = banco.con_valor("viejo");
    let (_sub, avisos) = contar(&r);
    banco.drenar();
    avisos.store(0, SeqCst);
    let version = r.state().version();
    for _ in 0..5 {
        let admision = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
        assert!(matches!(
            admision,
            Admission::Rejected(RejectReason::QueueFull)
        ));
        banco.drenar();
    }
    assert_eq!(
        r.snapshot_with_failure(),
        (
            listo("viejo"),
            Some(TaskFailure::Rejected(RejectReason::QueueFull))
        )
    );
    assert_eq!(avisos.load(SeqCst), 1);
    assert_eq!(r.state().version(), version + 1);
}

#[test]
fn un_rechazo_por_otra_causa_vuelve_a_avisar() {
    let (banco, _ocupados, _relleno) = saturado();
    let r = banco.recurso();
    let (_sub, avisos) = contar(&r);
    let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
    banco.drenar();
    let cerrada = banco.executor.open_session();
    cerrada.close(Duration::ZERO);
    let _ = r.load_cancellable_in(&cerrada, sin_plazo(), |_| Ok("b".into()));
    banco.drenar();
    assert_eq!(avisos.load(SeqCst), 2);
    assert_eq!(
        r.failure(),
        Some(TaskFailure::Rejected(RejectReason::ShuttingDown))
    );
}

/// Un observador que reintenta en cuanto ve el rechazo, con el ejecutor saturado.
#[test]
fn reintentar_desde_el_observador_no_se_realimenta() {
    let (banco, _ocupados, _relleno) = saturado();
    let r = banco.recurso();
    let intentos = Arc::new(AtomicUsize::new(0));
    let (reintento, sesion, suma) = (r.clone(), banco.session.clone(), Arc::clone(&intentos));
    let sub = r.state().subscribe(move |_| {
        if matches!(reintento.failure(), Some(TaskFailure::Rejected(_))) {
            suma.fetch_add(1, SeqCst);
            let _ = reintento.load_cancellable_in(&sesion, sin_plazo(), |_| Ok("b".into()));
        }
    });
    let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
    let mut cuadros = 0;
    while cuadros < 500 && (banco.runtime.drain() || banco.runtime.has_pending()) {
        cuadros += 1;
    }
    assert!(
        intentos.load(SeqCst) <= 1,
        "{} reintentos en {cuadros} cuadros",
        intentos.load(SeqCst)
    );
    assert!(r.failure().is_some());
    drop(sub);
}

/// Igual, pero la aplicación reintenta fuera del callback: ahí no hay límite de
/// saltos que la frene.
#[test]
fn reintentar_en_cada_cuadro_no_se_realimenta() {
    let (banco, _ocupados, _relleno) = saturado();
    let r = banco.recurso();
    let (_sub, avisos) = contar(&r);
    let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
    let mut reintentos = 0;
    while reintentos < 300 && banco.runtime.drain() {
        if matches!(r.failure(), Some(TaskFailure::Rejected(_))) {
            reintentos += 1;
            let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
        }
    }
    assert_eq!((reintentos, avisos.load(SeqCst)), (1, 1));
}

#[test]
fn un_rechazo_despues_de_un_timeout_o_de_un_reset_avisa() {
    let banco = Banco::crear(1, 2);
    banco.executor.timer().set_manual();
    let _ocupados = banco.ocupar(1);
    let r = banco.recurso();
    banco.cargar(&r, plazo(HORA), |_| Ok("a".into()));
    banco.vencer();
    sin_cola(&banco);
    assert!(vencio(&r));
    let _relleno: Vec<_> = (0..2)
        .map(|_| {
            let otro = banco.recurso();
            banco.cargar(&otro, sin_plazo(), |_| Ok("a".into()));
            otro
        })
        .collect();
    let (_sub, avisos) = contar(&r);
    banco.drenar();
    avisos.store(0, SeqCst);
    let rechazado = Some(TaskFailure::Rejected(RejectReason::QueueFull));
    let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
    banco.drenar();
    assert_eq!((r.failure(), avisos.load(SeqCst)), (rechazado, 1));
    assert!(r.reset());
    banco.drenar();
    assert_eq!((r.failure(), avisos.load(SeqCst)), (None, 2));
    let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
    banco.drenar();
    assert_eq!((r.failure(), avisos.load(SeqCst)), (rechazado, 3));
}

/// Aceptar una carga borra la causa: el rechazo siguiente es noticia otra vez.
#[test]
fn un_rechazo_despues_de_una_carga_aceptada_vuelve_a_avisar() {
    let banco = Banco::real(1);
    let cerrada = banco.executor.open_session();
    cerrada.close(Duration::ZERO);
    let r = banco.recurso();
    let (_sub, avisos) = contar(&r);
    for esperado in [1, 2, 3] {
        let _ = r.load_cancellable_in(&cerrada, sin_plazo(), |_| Ok("x".into()));
        banco.drenar();
        assert_eq!(avisos.swap(0, SeqCst), 1, "rechazo {esperado}");
        let h = banco.cargar(&r, sin_plazo(), |_| Ok("a".into()));
        hasta("termina", || h.is_finished());
        banco.drenar();
        assert_eq!(r.snapshot_with_failure(), (listo("a"), None));
        avisos.store(0, SeqCst);
    }
}

/// El intento es de la cuenta A; antes de que se resuelva, la aplicación cambia de
/// cuenta con `reset`. Su rechazo no aparece en la cuenta B.
#[test]
fn un_rechazo_de_antes_del_reset_no_aparece_despues() {
    let banco = Banco::simulado(1);
    let r = banco.con_valor("cuenta A");
    let sesion = banco.executor.open_session();
    let puerta = banco.pausar(PausePoint::AfterReserve);
    let (recurso, de_a) = (r.clone(), sesion.clone());
    let intento =
        thread::spawn(move || recurso.load_cancellable_in(&de_a, sin_plazo(), |_| Ok("A".into())));
    puerta.wait_reached();
    sesion.close(Duration::ZERO);
    assert!(r.reset());
    puerta.release();
    assert!(matches!(
        intento.join().unwrap(),
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
    assert_eq!(r.snapshot_with_failure(), (ResourceState::Idle, None));
}

/// Un `Computed` que muestra la causa no se recalcula por rechazos repetidos.
#[test]
fn un_computed_no_se_recalcula_por_rechazos_repetidos() {
    let (banco, _ocupados, _relleno) = saturado();
    let r = banco.recurso();
    let calculos = Arc::new(AtomicUsize::new(0));
    let (fuente, suma) = (r.clone(), Arc::clone(&calculos));
    let texto = Computed::new(move || {
        suma.fetch_add(1, SeqCst);
        format!("{:?}", fuente.failure())
    });
    assert_eq!(texto.get(), "None");
    for _ in 0..5 {
        let _ = banco.intentar(&r, sin_plazo(), |_| Ok("b".into()));
        banco.drenar();
    }
    assert!(texto.get().contains("QueueFull"));
    assert!(calculos.load(SeqCst) <= 3, "{calculos:?}");
}
