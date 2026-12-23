//! ASYNC-039 (TAREA 014-B3.1.1): `reset()`, soltar el último `Resource` y desmontar el
//! `Scope` de una tarea no esperan a quien esté escribiendo el recurso, y nada de lo que
//! estaba en curso aparece después.
//!
//! La prueba de que no esperan es de orden, como en el resto del módulo: retornan antes
//! de que la prueba suelte lo retenido.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, Weak};
use std::thread::ThreadId;

use super::*;
use crate::state::signal::Signal;
use crate::state::task::TaskFailure;
use crate::state::{Computed, act_as_ui_thread};

mod azar;
mod carreras;
mod estres;

type Estado<T> = ResourceState<T, String>;
type Caja = Resource<Valor, String>;

const VACIO: Estado<String> = ResourceState::Idle;

fn interrumpida(motivo: CancelReason) -> Option<TaskOutcome> {
    Some(TaskOutcome::Cancelled(Interrupted::Cancelled(motivo)))
}

fn hub() -> Arc<ReactiveHub> {
    Arc::new(ReactiveHub::new())
}

/// Qué operación de un [`Valor`] se traba.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cual {
    Clon,
    Igualdad,
    Destructor,
    /// El destructor no se traba: entra en pánico.
    Panico,
}

struct Puerta {
    cual: Cual,
    armada: AtomicBool,
    llego: Sender<ThreadId>,
    abierta: Mutex<Receiver<()>>,
}

impl Puerta {
    /// Se traba una vez, hasta que se suelte el emisor que devuelve [`puerta`].
    fn pasar(&self, cual: Cual) {
        if self.cual == cual && self.armada.swap(false, SeqCst) {
            let _ = self.llego.send(thread::current().id());
            assert_ne!(cual, Cual::Panico, "pánico de un destructor de la app");
            let _ = self.abierta.lock().unwrap().recv_timeout(TOPE);
        }
    }
}

/// La puerta, por dónde avisa que alguien llegó a ella, y lo que la abre al soltarse.
fn puerta(cual: Cual) -> (Arc<Puerta>, Receiver<ThreadId>, Sender<()>) {
    let (llego, avisos) = mpsc::channel();
    let (abrir, abierta) = mpsc::channel();
    let puerta = Puerta {
        cual,
        armada: AtomicBool::new(false),
        llego,
        abierta: Mutex::new(abierta),
    };
    (Arc::new(puerta), avisos, abrir)
}

/// Valor de la aplicación: su código puede tardar, y cuenta cuántas copias viven.
struct Valor {
    texto: &'static str,
    puerta: Option<Arc<Puerta>>,
    vivos: Option<Arc<AtomicUsize>>,
}

impl Valor {
    fn nuevo(texto: &'static str) -> Self {
        Self {
            texto,
            puerta: None,
            vivos: None,
        }
    }

    fn con(texto: &'static str, puerta: &Arc<Puerta>) -> Self {
        let mut valor = Self::nuevo(texto);
        valor.puerta = Some(Arc::clone(puerta));
        valor
    }

    fn contado(texto: &'static str, vivos: &Arc<AtomicUsize>) -> Self {
        vivos.fetch_add(1, SeqCst);
        let mut valor = Self::nuevo(texto);
        valor.vivos = Some(Arc::clone(vivos));
        valor
    }

    fn pasar(&self, cual: Cual) {
        if let Some(puerta) = &self.puerta {
            puerta.pasar(cual);
        }
    }
}

impl Clone for Valor {
    fn clone(&self) -> Self {
        self.pasar(Cual::Clon);
        if let Some(vivos) = &self.vivos {
            vivos.fetch_add(1, SeqCst);
        }
        let mut otro = Self::nuevo(self.texto);
        otro.puerta.clone_from(&self.puerta);
        otro.vivos.clone_from(&self.vivos);
        otro
    }
}

impl PartialEq for Valor {
    fn eq(&self, otro: &Self) -> bool {
        self.pasar(Cual::Igualdad);
        self.texto == otro.texto
    }
}

impl Drop for Valor {
    fn drop(&mut self) {
        if let Some(vivos) = &self.vivos {
            vivos.fetch_sub(1, SeqCst);
        }
        self.pasar(Cual::Destructor);
        self.pasar(Cual::Panico);
    }
}

/// Con lo publicado ya entregado: la cola de notificaciones no retiene el valor.
fn caja(hub: &Arc<ReactiveHub>, valor: Valor) -> Caja {
    let r = Caja::new_in(Arc::clone(hub));
    assert!(r.start() && r.resolve(valor));
    while StateRuntime::with_hub(Arc::clone(hub)).drain() {}
    r
}

fn texto(hub: &Arc<ReactiveHub>, valor: &str) -> Texto {
    let r = Texto::new_in(Arc::clone(hub));
    assert!(r.start() && r.resolve(valor.to_owned()));
    r
}

/// Otro hilo está dentro de un `update` que va a publicar un valor.
struct Escritura {
    abrir: Sender<()>,
    hilo: thread::JoinHandle<bool>,
}

impl Escritura {
    fn de<T>(senal: &Signal<Estado<T>>, nuevo: Estado<T>) -> Self
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        let (entro, espera) = mpsc::channel();
        let (abrir, orden) = mpsc::channel::<()>();
        let senal = senal.clone();
        let hilo = thread::spawn(move || {
            senal
                .update(|estado| {
                    let _ = entro.send(());
                    let _ = orden.recv_timeout(TOPE * 3);
                    *estado = nuevo;
                })
                .is_some()
        });
        espera.recv_timeout(TOPE).expect("entró en el reductor");
        Self { abrir, hilo }
    }

    /// La deja terminar. `true` si publicó.
    fn terminar(self) -> bool {
        drop(self.abrir);
        self.hilo.join().expect("la escritura termina")
    }
}

/// Lo que ve un suscriptor, en orden.
fn escuchar(r: &Texto) -> (Arc<Mutex<Vec<Estado<String>>>>, crate::state::Subscription) {
    let visto = Arc::new(Mutex::new(Vec::new()));
    let sub = {
        let visto = Arc::clone(&visto);
        r.state()
            .subscribe(move |estado| visto.lock().unwrap().push(estado.clone()))
    };
    (visto, sub)
}

fn nucleo<T>(r: &Resource<T, String>) -> Weak<impl Sized + use<T>>
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    Arc::downgrade(&r.share_internal())
}

fn sin_nucleo<T>(nucleo: &Weak<T>) {
    hasta("se libera el núcleo", || nucleo.strong_count() == 0);
}

// ───────────────────────── reset ─────────────────────────

#[test]
fn e01_reset_con_un_update_en_curso_no_espera() {
    let r = texto(&hub(), "A");
    let tardia = Escritura::de(r.state(), listo("A tardío"));
    let m = medir("reset, update en curso", || r.reset(), || ());
    assert!(m.antes && m.valor);
    assert_eq!(r.snapshot(), VACIO);
    assert!(!tardia.terminar(), "la escritura anterior no se aplica");
    assert_eq!(r.snapshot(), VACIO);
}

/// `set` compara, y `update` además clona: cualquiera puede tardar en código de la app.
#[test]
fn e02_reset_con_una_comparacion_o_una_copia_lenta() {
    for cual in [Cual::Igualdad, Cual::Clon] {
        let (puerta, llego, abrir) = puerta(cual);
        let r = caja(&hub(), Valor::con("A", &puerta));
        puerta.armada.store(true, SeqCst);
        let senal = r.state().clone();
        let hilo = thread::spawn(move || match cual {
            Cual::Igualdad => senal.set(ResourceState::Ready(Valor::nuevo("A tardío"))),
            _ => senal
                .update(|s| *s = ResourceState::Ready(Valor::nuevo("A tardío")))
                .is_some(),
        });
        llego.recv_timeout(TOPE).expect("la app está dentro");
        let m = medir(&format!("reset, {cual:?} lenta"), || r.reset(), || ());
        assert!(m.antes && m.valor, "{cual:?}");
        assert!(matches!(r.snapshot(), ResourceState::Idle));
        drop(abrir);
        assert!(!hilo.join().unwrap(), "{cual:?}: no se aplica");
        assert!(matches!(r.snapshot(), ResourceState::Idle));
    }
}

/// Una escritura que ya había empezado y todavía no tenía turno tampoco se aplica, y su
/// reductor no llega a correr.
#[test]
fn e03_las_escrituras_en_espera_son_anteriores_al_reset() {
    let r = texto(&hub(), "A");
    let primera = Escritura::de(r.state(), listo("A 1"));
    let corrio = Arc::new(AtomicBool::new(false));
    let (con_update, con_set) = {
        let (a, b, corrio) = (r.state().clone(), r.state().clone(), Arc::clone(&corrio));
        (
            thread::spawn(move || {
                a.update(|s| {
                    corrio.store(true, SeqCst);
                    *s = listo("A 2");
                })
                .is_some()
            }),
            thread::spawn(move || b.set(listo("A 3"))),
        )
    };
    hasta("esperan su turno", || r.state().writers_waiting() == 2);
    let m = medir("reset, dos en espera", || r.reset(), || ());
    assert!(m.antes && m.valor);
    assert!(!con_update.join().unwrap() && !con_set.join().unwrap());
    assert!(!corrio.load(SeqCst), "el reductor no corre");
    assert!(!primera.terminar());
    assert_eq!(r.snapshot(), VACIO);
}

/// Con el escritor de A todavía trabado, B usa el mismo recurso con normalidad.
#[test]
fn e04_la_cuenta_siguiente_usa_el_recurso_con_el_escritor_anterior_dentro() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("A");
    let tardia = Escritura::de(r.state(), listo("A tardío"));
    assert!(r.reset());
    let carga = banco.cargar(&r, |_| Ok("B".into()));
    hasta("B carga", || carga.is_finished());
    assert_eq!(r.snapshot(), listo("B"));
    assert!(r.start() && r.resolve("B 2".into()), "también a mano");
    assert!(r.state().set(listo("B 3")), "y escribiendo la señal");
    assert!(!tardia.terminar());
    assert_eq!(r.snapshot(), listo("B 3"));
}

/// El aviso de `Idle` llega una vez y nunca lo sigue un dato anterior.
#[test]
fn e05_un_suscriptor_ve_idle_una_vez_y_nada_de_antes() {
    let hub = hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let r = texto(&hub, "A");
    while runtime.drain() {}
    let (visto, _sub) = escuchar(&r);
    let tardia = Escritura::de(r.state(), listo("A tardío"));
    assert!(r.reset());
    while runtime.drain() {}
    assert!(!tardia.terminar());
    while runtime.drain() {}
    assert_eq!(*visto.lock().unwrap(), [VACIO]);
}

/// Un `Computed` derivado del recurso tampoco vuelve al total anterior.
#[test]
fn e06_un_computed_no_recupera_el_total_anterior() {
    let hub = hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let r = texto(&hub, "A 100");
    let total = {
        let r = r.clone();
        Computed::new(move || r.value().unwrap_or_else(|| "sin total".into()))
    };
    let tardia = Escritura::de(r.state(), listo("A 200"));
    assert!(r.reset());
    while runtime.drain() {}
    assert_eq!(total.get(), "sin total");
    assert!(!tardia.terminar());
    while runtime.drain() {}
    assert_eq!(total.get(), "sin total");
}

#[test]
fn e07_reset_de_una_carga_en_curso_con_el_recurso_retenido() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("viejo");
    let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
    let mut retenido = Retenido::nuevo(&r);
    let m = medir("reset, carga y update", || r.reset(), || ());
    assert!(m.antes && m.valor && !retenido.esta_suelto());
    assert_eq!(r.snapshot(), VACIO);
    assert_eq!(tarea.outcome(), interrumpida(CancelReason::Explicit));
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!(r.snapshot(), VACIO, "la respuesta tardía no se publica");
    retenido.soltar();
    assert_eq!(r.snapshot(), VACIO);
}

/// La sesión se cerró con el recurso tomado: su tarea está decidida y sin publicar.
#[test]
fn e08_reset_completa_lo_que_decidio_un_cierre() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
    let mut retenido = Retenido::nuevo(&r);
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (1, 1));
    let m = medir("reset tras cerrar la sesión", || r.reset(), || ());
    assert!(m.antes);
    assert_eq!(r.snapshot(), VACIO);
    assert_eq!(tarea.outcome(), cerrada(), "la decidió el cierre");
    retenido.soltar();
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!(r.snapshot(), VACIO);
}

/// Entre que un cierre decide y publica, `reset` publica por él: al volver ya se ve por
/// qué terminó cada tarea.
#[test]
fn e38_reset_publica_lo_que_un_cierre_acaba_de_decidir() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let (activa, abrir) = banco.bloqueada(&r, "A tardío");
    let espera = banco.cargar(&r, |_| Ok("A en espera".into()));
    for tarea in [&activa, &espera] {
        assert!(tarea.record_for_test().decide(CancelReason::Shutdown));
        assert_eq!(tarea.outcome(), None, "todavía no se publicó");
    }
    assert!(r.reset());
    assert_eq!((activa.outcome(), espera.outcome()), (cerrada(), cerrada()));
    assert_eq!(r.snapshot(), VACIO);
    drop(abrir);
}

#[test]
fn e09_reset_quita_la_causa_del_fallo_con_el_recurso_retenido() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let tarea = banco.cargar(&r, |_| panic!("dato de A"));
    hasta("falla", || tarea.is_finished());
    assert_eq!(r.failure(), Some(TaskFailure::Panicked));
    let _retenido = Retenido::nuevo(&r);
    let m = medir("reset con un fallo anterior", || r.reset(), || ());
    assert!(m.antes && m.valor);
    assert_eq!(r.snapshot_with_failure(), (VACIO, None));
}

/// Los dos retornan, y solo uno tenía algo que quitar.
#[test]
fn e10_dos_resets_a_la_vez_con_el_recurso_retenido() {
    for _ in 0..50 {
        let r = texto(&hub(), "A");
        let tardia = Escritura::de(r.state(), listo("A tardío"));
        let salida = Barrier::new(2);
        let uno = || {
            salida.wait();
            r.reset()
        };
        let aplicados = thread::scope(|s| {
            let hilos = [s.spawn(uno), s.spawn(uno)];
            hilos
                .map(|h| usize::from(h.join().unwrap()))
                .iter()
                .sum::<usize>()
        });
        assert_eq!(aplicados, 1);
        assert!(!tardia.terminar());
        assert_eq!(r.snapshot(), VACIO);
    }
}

/// Un `cancel()` que esperaba al escritor termina cuando el reset le quita el recurso.
#[test]
fn e11_un_cancel_en_espera_termina_con_el_reset() {
    let r = texto(&hub(), "A");
    assert!(r.start());
    let mut retenido = Retenido::nuevo(&r);
    let cancela = {
        let r = r.clone();
        thread::spawn(move || r.cancel())
    };
    hasta("espera", || r.state().writers_waiting() == 1);
    assert!(r.reset());
    assert!(!cancela.join().unwrap(), "el reset llegó antes");
    assert!(!retenido.esta_suelto());
    assert_eq!(r.snapshot(), VACIO);
    retenido.soltar();
}

/// Una carga anterior que se rechaza tarde no anota su fallo sobre lo ya limpiado.
#[test]
fn e39_un_rechazo_anterior_no_deja_su_causa_despues_del_reset() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let _ = banco.session.close(CERO);
    let retenido = Retenido::nuevo(&r);
    let rechazada = {
        let (r, sesion) = (r.clone(), banco.session.clone());
        thread::spawn(move || {
            r.load_cancellable_in(&sesion, TaskOptions::default(), |_| Ok("A".into()))
        })
    };
    hasta("espera", || r.state().writers_waiting() == 1);
    assert!(r.reset());
    assert!(matches!(
        rechazada.join().unwrap(),
        Admission::Rejected(RejectReason::ShuttingDown)
    ));
    assert_eq!(r.snapshot_with_failure(), (VACIO, None));
    drop(retenido);
}

/// Una señal cualquiera conserva su contrato: `update` no se descarta ni se pierde.
#[test]
fn e12_las_demas_escrituras_siguen_siendo_en_serie() {
    let senal = Signal::new_in(listo("0"), hub());
    let primera = Escritura::de(&senal, listo("1"));
    let segunda = {
        let senal = senal.clone();
        thread::spawn(move || senal.update(|s| *s = listo("2")).is_some())
    };
    hasta("espera su turno", || senal.writers_waiting() == 1);
    assert_eq!(senal.get(), listo("0"));
    assert!(primera.terminar(), "se aplica");
    assert!(segunda.join().unwrap(), "se aplica después");
    assert_eq!(senal.get(), listo("2"));
}

/// Un reductor que entra en pánico después del reset no deja el recurso trabado.
#[test]
fn e13_un_panico_del_escritor_anterior_no_afecta_al_siguiente() {
    let r = texto(&hub(), "A");
    let (entro, espera) = mpsc::channel();
    let (abrir, orden) = mpsc::channel::<()>();
    let senal = r.state().clone();
    let hilo = thread::spawn(move || {
        let _ = senal.update(|_| {
            let _ = entro.send(());
            let _ = orden.recv_timeout(TOPE);
            panic!("pánico de la app");
        });
    });
    espera.recv_timeout(TOPE).unwrap();
    assert!(r.reset() && r.start());
    drop(abrir);
    assert!(hilo.join().is_err());
    assert!(r.resolve("B".into()), "no lo soltó quien ya no lo tenía");
    assert_eq!(r.snapshot(), listo("B"));
}

#[test]
fn e14_reset_dentro_de_un_reductor_sigue_en_panico_y_no_toca_nada() {
    let r = texto(&hub(), "A");
    let otra = Signal::new_in(0, hub());
    let dentro = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = otra.update(|_| r.reset());
    }));
    assert!(dentro.is_err());
    assert_eq!(r.snapshot(), listo("A"));
    assert!(r.reset() && otra.set(1), "todo sigue utilizable");
}

/// Un recurso sensible sigue siéndolo, y la escritura descartada no deja copias.
#[test]
fn e15_no_quedan_copias_de_un_valor_sensible() {
    let vivos = Arc::new(AtomicUsize::new(0));
    let r = caja(&hub(), Valor::contado("clave de A", &vivos));
    r.state().mark_sensitive();
    let tardia = Escritura::de(
        r.state(),
        ResourceState::Ready(Valor::contado("clave nueva de A", &vivos)),
    );
    assert!(r.reset());
    assert!(r.state().is_sensitive());
    assert!(!tardia.terminar());
    assert_eq!(vivos.load(SeqCst), 0, "se destruyeron todas");
}

/// Reset desde la notificación del propio reset, con el escritor anterior dentro.
#[test]
fn e16_un_callback_que_vuelve_a_pedir_reset() {
    let hub = hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let r = texto(&hub, "A");
    while runtime.drain() {}
    let veces = Arc::new(AtomicUsize::new(0));
    let _sub = {
        let (otro, veces) = (r.clone(), Arc::clone(&veces));
        r.state().subscribe(move |_| {
            veces.fetch_add(1, SeqCst);
            assert!(!otro.reset(), "ya estaba vacío");
        })
    };
    let tardia = Escritura::de(r.state(), listo("A tardío"));
    let m = medir("reset con callback", || r.reset(), || ());
    assert!(m.antes && m.valor);
    while runtime.drain() {}
    assert_eq!(veces.load(SeqCst), 1);
    assert!(!tardia.terminar());
}

/// La causa del fallo, el valor y los vuelos manuales anteriores quedan fuera a la vez.
#[test]
fn e17_un_vuelo_manual_anterior_no_publica_sobre_el_siguiente() {
    let r = texto(&hub(), "viejo");
    let de_a = r.start_flight().unwrap();
    let _retenido = Retenido::nuevo(&r);
    let m = medir("reset con vuelo manual", || r.reset(), || ());
    assert!(m.antes && m.valor);
    let de_b = r.start_flight().unwrap();
    assert!(!de_a.resolve("A".into()));
    assert!(r.is_loading(), "el de B sigue abierto");
    assert!(de_b.resolve("B".into()));
    assert_eq!(r.snapshot(), listo("B"));
}

/// El recurso vuelve a `Loading` por otro camino, sin vuelo manual: el anterior no lo
/// toma por suyo.
#[test]
fn e19_un_vuelo_manual_anterior_no_publica_en_un_loading_ajeno() {
    let r = texto(&hub(), "viejo");
    let de_a = r.start_flight().unwrap();
    assert!(r.reset());
    assert!(r.state().set(ResourceState::Loading));
    assert!(!de_a.resolve("A".into()));
    assert!(r.is_loading());
}

/// Mil limpiezas con el mismo escritor trabado: ni se acumulan ni esperan.
#[test]
fn e18_mil_resets_con_un_escritor_que_no_termina() {
    let r = texto(&hub(), "A");
    let tardia = Escritura::de(r.state(), listo("A tardío"));
    let m = medir(
        "mil resets con un update en curso",
        || {
            assert!(r.reset());
            for n in 0..1000 {
                assert!(r.start() && r.resolve(n.to_string()) && r.reset());
            }
        },
        || (),
    );
    assert!(m.antes);
    assert_eq!(r.state().writers_waiting(), 0);
    assert!(!tardia.terminar());
    assert_eq!(r.snapshot(), VACIO);
}

// ───────────────────────── último propietario ─────────────────────────

/// En cada estado, con un escritor dentro. La señal externa conserva su escritura: es de
/// quien todavía la tiene.
#[test]
fn e20_soltar_el_ultimo_con_un_escritor_no_espera() {
    type Preparar = fn(&Texto);
    let casos: [(&str, Preparar, Estado<String>); 3] = [
        ("Idle", |r| assert!(r.reset()), VACIO),
        ("Ready", |_| (), listo("A")),
        (
            "Failed",
            |r| assert!(r.start() && r.fail("sin red".into())),
            ResourceState::Failed("sin red".into()),
        ),
    ];
    for (caso, preparar, estado) in casos {
        let r = texto(&hub(), "A");
        preparar(&r);
        let (senal, nucleo) = (r.state().clone(), nucleo(&r));
        let escritura = Escritura::de(&senal, listo("de quien tiene la señal"));
        let m = medir(&format!("soltar en {caso}"), move || drop(r), || ());
        assert!(m.antes, "{caso}");
        assert_eq!(senal.get(), estado, "{caso}");
        sin_nucleo(&nucleo);
        assert!(escritura.terminar(), "{caso}: no es suya");
        assert_eq!(senal.get(), listo("de quien tiene la señal"));
    }
}

/// El `ManualFlight` queda vivo: no puede publicar desde que se soltó el recurso, aunque
/// el estado todavía no se haya podido actualizar.
#[test]
fn e21_soltar_el_ultimo_con_un_vuelo_manual_vivo() {
    let r = texto(&hub(), "A");
    let vuelo = r.start_flight().unwrap();
    let (senal, nucleo) = (r.state().clone(), nucleo(&r));
    let mut retenido = Retenido::nuevo(&r);
    let m = medir("soltar con vuelo manual", move || drop(r), || ());
    assert!(m.antes);
    assert_eq!(senal.get(), ResourceState::Loading, "todavía retenido");
    let publica = thread::spawn(move || vuelo.resolve("A tardío".into()));
    retenido.soltar();
    assert!(!publica.join().unwrap());
    hasta("vuelve al último estable", || senal.get() == listo("A"));
    sin_nucleo(&nucleo);
}

#[test]
fn e22_soltar_el_ultimo_con_una_tarea_corriendo_y_otra_en_espera() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let (activa, abrir) = banco.bloqueada(&r, "A tardío");
    let corrio = Arc::new(AtomicBool::new(false));
    let pendiente = {
        let corrio = Arc::clone(&corrio);
        banco.cargar(&r, move |_| {
            corrio.store(true, SeqCst);
            Ok("A pendiente".into())
        })
    };
    let (senal, nucleo) = (r.state().clone(), nucleo(&r));
    let mut retenido = Retenido::nuevo(&r);
    let m = medir("soltar con dos tareas", move || drop(r), || ());
    assert!(m.antes);
    // El resultado se ve junto con el estado del recurso, que sigue retenido.
    assert_eq!(pendiente.outcome(), None);
    assert!(
        !pendiente.cancel_scope_dismounted(),
        "pero ya está decidida"
    );
    drop(abrir);
    retenido.soltar();
    hasta("retorna", || activa.is_finished());
    hasta("vuelve al último estable", || senal.get() == listo("A"));
    assert!(pendiente.is_finished());
    assert_eq!(
        pendiente.outcome(),
        interrumpida(CancelReason::OwnerDropped)
    );
    let de_la_activa = activa.outcome();
    assert!(
        de_la_activa == interrumpida(CancelReason::OwnerDropped)
            || de_la_activa == interrumpida(CancelReason::Superseded),
        "{de_la_activa:?}"
    );
    assert!(!corrio.load(SeqCst));
    sin_nucleo(&nucleo);
}

#[test]
fn e23_soltar_el_ultimo_con_una_tarea_en_cola() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("A");
    let vivos = Arc::new(AtomicUsize::new(0));
    let captura = Valor::contado("captura", &vivos);
    let en_cola = banco.cargar(&r, move |_| {
        let _ = &captura;
        Ok("no corre".into())
    });
    let (senal, nucleo) = (r.state().clone(), nucleo(&r));
    let retenido = Retenido::nuevo(&r);
    let m = medir("soltar con una en cola", move || drop(r), || ());
    assert!(m.antes);
    assert_eq!(vivos.load(SeqCst), 0, "sus capturas se destruyen ya");
    assert_eq!(banco.executor.counters().queued, 0);
    drop(retenido);
    hasta("vuelve al último estable", || senal.get() == listo("A"));
    assert!(en_cola.is_finished());
    assert_eq!(en_cola.outcome(), interrumpida(CancelReason::OwnerDropped));
    sin_nucleo(&nucleo);
    drop(ocupado);
}

/// `load_with` no se cancela al soltar el recurso (D-B-9), haya o no un escritor.
#[test]
fn e24_la_carga_heredada_sigue_publicando_en_la_senal() {
    let r = texto(&hub(), "A");
    let (abrir, orden) = mpsc::channel::<()>();
    assert!(r.load_with(move || {
        let _ = orden.recv_timeout(TOPE);
        Ok("heredado".into())
    }));
    let senal = r.state().clone();
    let mut retenido = Retenido::nuevo(&r);
    let m = medir("soltar con carga heredada", move || drop(r), || ());
    assert!(m.antes);
    retenido.soltar();
    assert_eq!(senal.get(), ResourceState::Loading);
    drop(abrir);
    hasta("publica", || senal.get() == listo("heredado"));
}

/// El escritor suelta el último propietario desde su propio reductor: ese hilo tiene el
/// recurso, así que no se puede publicar hasta que salga.
#[test]
fn e25_soltar_el_ultimo_dentro_de_un_reductor() {
    let banco = Banco::nuevo(1);
    for propia in [true, false] {
        let r = banco.con_valor("A");
        let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
        let (senal, nucleo) = (r.state().clone(), nucleo(&r));
        let otra = Signal::new_in(listo("x"), Arc::clone(&banco.hub));
        let donde = if propia { senal.clone() } else { otra };
        let mut r = Some(r);
        let _ = donde.update(|_| drop(r.take()));
        hasta("vuelve al último estable", || senal.get() == listo("A"));
        assert_eq!(tarea.outcome(), interrumpida(CancelReason::OwnerDropped));
        drop(abrir);
        hasta("retorna", || tarea.is_finished());
        assert_eq!(senal.get(), listo("A"));
        sin_nucleo(&nucleo);
    }
}

/// Soltarlo desde la propia tarea, que es quien publicaría.
#[test]
fn e26_soltar_el_ultimo_desde_un_worker() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let senal = r.state().clone();
    let (dar, recibir) = mpsc::channel::<Texto>();
    let tarea = banco.cargar(&r, move |_| {
        drop(recibir.recv_timeout(TOPE).expect("lo recibe"));
        Ok("A tardío".into())
    });
    let nucleo = nucleo(&r);
    dar.send(r).unwrap();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(tarea.outcome(), interrumpida(CancelReason::OwnerDropped));
    assert_eq!(senal.get(), listo("A"));
    sin_nucleo(&nucleo);
}

/// Una señal externa mantiene vivo el valor; el núcleo no espera por ella.
#[test]
fn e27_una_senal_externa_conserva_el_valor_y_nada_mas() {
    let vivos = Arc::new(AtomicUsize::new(0));
    let r = caja(&hub(), Valor::contado("A", &vivos));
    let (senal, nucleo) = (r.state().clone(), nucleo(&r));
    drop(r);
    sin_nucleo(&nucleo);
    assert_eq!(vivos.load(SeqCst), 1, "lo retiene la app, no el motor");
    drop(senal);
    assert_eq!(vivos.load(SeqCst), 0);
}

/// Mientras el pool se apaga con el recurso tomado.
#[test]
fn e28_soltar_el_ultimo_durante_el_apagado() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
    let (senal, nucleo) = (r.state().clone(), nucleo(&r));
    let mut retenido = Retenido::nuevo(&r);
    let informe = banco.executor.shutdown(CERO);
    assert_eq!(informe.still_running, 1);
    let m = medir("soltar durante el apagado", move || drop(r), || ());
    assert!(m.antes);
    retenido.soltar();
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    hasta("vuelve al último estable", || senal.get() == listo("A"));
    assert_eq!(tarea.outcome(), cerrada(), "lo decidió el apagado");
    sin_nucleo(&nucleo);
}

/// Sin pool y sin nadie que pueda publicarlo después: el pendiente se completa igual.
#[test]
fn e29_lo_pendiente_se_completa_despues_de_apagar_el_pool() {
    let senal = {
        let banco = Banco::nuevo(1);
        let r = banco.con_valor("A");
        let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
        let senal = r.state().clone();
        let retenido = Retenido::nuevo(&r);
        drop(r);
        drop(abrir);
        assert!(!tarea.cancel_scope_dismounted(), "ya está decidida");
        let _ = banco.executor.shutdown(CERO);
        assert_eq!(senal.get(), ResourceState::Loading);
        drop(retenido);
        senal
    };
    hasta("vuelve al último estable", || senal.get() == listo("A"));
}

// ───────────────────────── destructores ─────────────────────────

/// En el hilo de interfaz, un valor cuyo destructor tarda lo destruye otro hilo, una vez.
#[test]
fn e30_el_hilo_de_interfaz_no_ejecuta_destructores() {
    type Soltar = fn(Caja);
    let casos: [(&str, Soltar); 4] = [
        ("reset", |r| assert!(r.reset())),
        ("último dueño", drop),
        ("carga nueva", |r| {
            assert!(r.start() && r.resolve(Valor::nuevo("B")));
        }),
        ("vuelo manual, último", |r| {
            let vuelo = r.start_flight().unwrap();
            drop(r);
            drop(vuelo);
        }),
    ];
    for (caso, soltar) in casos {
        let (puerta, llego, abrir) = puerta(Cual::Destructor);
        let vivos = Arc::new(AtomicUsize::new(1));
        let mut valor = Valor::con("A", &puerta);
        valor.vivos = Some(Arc::clone(&vivos));
        let r = caja(&hub(), valor);
        puerta.armada.store(true, SeqCst);
        let m = medir(
            &format!("destructor lento, {caso}"),
            move || {
                let _ui = act_as_ui_thread();
                soltar(r);
                thread::current().id()
            },
            || (),
        );
        assert!(m.antes, "{caso}");
        let quien = llego.recv_timeout(TOPE).expect("se destruye");
        assert_ne!(quien, m.valor, "{caso}");
        drop(abrir);
        assert_eq!(vivos.load(SeqCst), 0, "{caso}: una sola vez");
    }
}

/// Fuera del hilo de interfaz se destruye en el acto, como siempre.
#[test]
fn e31_en_otro_hilo_se_destruye_en_el_acto() {
    let vivos = Arc::new(AtomicUsize::new(0));
    let r = caja(&hub(), Valor::contado("A", &vivos));
    assert!(r.reset());
    assert_eq!(vivos.load(SeqCst), 0);
    assert!(r.start() && r.resolve(Valor::contado("A", &vivos)));
    drop(r);
    assert_eq!(vivos.load(SeqCst), 0);
}

/// Un destructor que entra en pánico no llega a la interfaz ni detiene a los demás.
#[test]
fn e32_un_destructor_en_panico_no_afecta_a_la_interfaz() {
    let (puerta, llego, _abrir) = puerta(Cual::Panico);
    let hub = hub();
    let malo = caja(&hub, Valor::con("A", &puerta));
    let vivos = Arc::new(AtomicUsize::new(0));
    let bueno = caja(&hub, Valor::contado("A", &vivos));
    puerta.armada.store(true, SeqCst);
    let _ui = act_as_ui_thread();
    drop(malo);
    drop(bueno);
    llego.recv_timeout(TOPE).expect("se destruye");
    hasta("el siguiente también", || vivos.load(SeqCst) == 0);
}

/// Lo que captura una tarea en cola que se retira desde la interfaz.
#[test]
fn e33_las_capturas_de_una_tarea_en_cola() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    type Retirar = fn(Texto, &TaskHandle);
    let casos: [(&str, Retirar); 4] = [
        ("reset", |r, _| assert!(r.reset())),
        ("cancel", |r, _| assert!(r.cancel())),
        ("último dueño", |r, _| drop(r)),
        ("desmontaje", |_, h| assert!(h.cancel_scope_dismounted())),
    ];
    for (caso, retirar) in casos {
        let (puerta, llego, abrir) = puerta(Cual::Destructor);
        let captura = Valor::con("captura", &puerta);
        let r = banco.con_valor("A");
        let tarea = banco.cargar(&r, move |_| {
            let _ = &captura;
            Ok("no corre".into())
        });
        puerta.armada.store(true, SeqCst);
        let m = medir(
            &format!("captura con destructor lento, {caso}"),
            || {
                let _ui = act_as_ui_thread();
                retirar(r, &tarea);
                thread::current().id()
            },
            || (),
        );
        assert!(m.antes, "{caso}");
        assert_ne!(llego.recv_timeout(TOPE).expect("se destruye"), m.valor);
        assert_eq!(
            banco.executor.counters().queued,
            0,
            "{caso}: devolvió su lugar"
        );
        drop(abrir);
    }
    drop(ocupado);
}

/// La cola estaba llena de cargas de A cuyas capturas tardan en destruirse. Al retirarlas,
/// las de B se admiten en el acto; y el cierre de la sesión informa lo que falta.
#[test]
fn e34_la_cola_llena_de_la_cuenta_anterior_no_rechaza_a_la_siguiente() {
    const COLA: usize = 4;
    let banco = Banco::crear(1, COLA);
    let ocupado = banco.ocupar(1);
    let de_a: Vec<_> = (0..COLA)
        .map(|_| {
            let (puerta, llego, abrir) = puerta(Cual::Destructor);
            let captura = Valor::con("captura", &puerta);
            let r = banco.con_valor("A");
            banco.cargar(&r, move |_| {
                let _ = &captura;
                Ok("no corre".into())
            });
            puerta.armada.store(true, SeqCst);
            (r, llego, abrir)
        })
        .collect();
    let de_b = banco.executor.open_session();
    let r = banco.con_valor("vacío");
    let intento = r.load_cancellable_in(&de_b, TaskOptions::default(), |_| Ok("B".into()));
    assert!(matches!(
        intento,
        Admission::Rejected(RejectReason::QueueFull)
    ));
    let cargas: Vec<_> = {
        let _ui = act_as_ui_thread();
        for (r, ..) in &de_a {
            assert!(r.reset());
        }
        // En el mismo paso, sin dar tiempo a los destructores.
        (0..COLA)
            .map(|_| {
                let r = banco.con_valor("vacío");
                let tarea = banco.cargar_en(&de_b, &r, |_| Ok("B".into()));
                (r, tarea)
            })
            .collect()
    };
    let informe = banco.session.close(CERO);
    assert_eq!((informe.cancelled, informe.still_running), (0, 0));
    assert!(informe.pending_cleanup > 0, "quedan capturas sin destruir");
    drop(ocupado);
    for (r, tarea) in &cargas {
        hasta("B carga", || tarea.is_finished());
        assert_eq!(r.snapshot(), listo("B"));
    }
    for (_, _, abrir) in de_a {
        drop(abrir);
    }
    banco.exigir_vacio();
}

/// El destructor de un valor consulta y usa recursos, incluso el suyo.
#[test]
fn e35_un_destructor_que_usa_el_recurso() {
    #[derive(Clone)]
    struct Usa(Arc<Mutex<Option<Interno>>>, Texto, Sender<Estado<String>>);
    type Interno = Resource<Usa, String>;
    impl PartialEq for Usa {
        fn eq(&self, _: &Self) -> bool {
            false
        }
    }
    impl Drop for Usa {
        fn drop(&mut self) {
            if let Some(propio) = self.0.lock().unwrap().take() {
                assert!(matches!(propio.snapshot(), ResourceState::Idle));
                assert!(propio.start(), "el recurso no está tomado");
                assert!(self.1.start() && self.1.resolve("desde el destructor".into()));
                let _ = self.2.send(self.1.snapshot());
            }
        }
    }
    for en_interfaz in [false, true] {
        let (tx, rx) = mpsc::channel();
        let (hub, celda) = (hub(), Arc::new(Mutex::new(None)));
        let r = Interno::new_in(Arc::clone(&hub));
        let otro = Texto::new_in(Arc::clone(&hub));
        assert!(r.start() && r.resolve(Usa(Arc::clone(&celda), otro, tx)));
        *celda.lock().unwrap() = Some(r.clone());
        let _ui = en_interfaz.then(act_as_ui_thread);
        assert!(r.reset());
        assert_eq!(
            rx.recv_timeout(TOPE).expect("terminó"),
            listo("desde el destructor")
        );
    }
}

/// El destructor de lo que capturaba una tarea de A inicia otra tarea.
#[test]
fn e36_un_destructor_que_inicia_otra_tarea() {
    struct Lanza(SessionHandle, Texto, Sender<TaskHandle>);
    impl Drop for Lanza {
        fn drop(&mut self) {
            let _ = self.2.send(admitida(self.1.load_cancellable_in(
                &self.0,
                TaskOptions::default(),
                |_| Ok("B".into()),
            )));
        }
    }
    let banco = Banco::nuevo(1);
    for en_interfaz in [false, true] {
        let ocupado = banco.ocupar(1);
        let (r, siguiente) = (banco.con_valor("A"), banco.con_valor("vacío"));
        let (tx, rx) = mpsc::channel();
        let lanza = Lanza(banco.session.clone(), siguiente.clone(), tx);
        banco.cargar(&r, move |_| {
            let _ = &lanza;
            Ok("no corre".into())
        });
        let _ui = en_interfaz.then(act_as_ui_thread);
        assert!(r.reset());
        let tarea = rx.recv_timeout(TOPE).expect("se admitió");
        drop(ocupado);
        hasta("corre", || tarea.is_finished());
        assert_eq!(siguiente.snapshot(), listo("B"));
        assert_eq!(r.snapshot(), VACIO);
    }
}

/// Un suscriptor del recurso captura algo con un destructor lento.
#[test]
fn e37_los_suscriptores_del_ultimo_recurso() {
    let (puerta, llego, abrir) = puerta(Cual::Destructor);
    let r = texto(&hub(), "A");
    assert!(r.reset(), "vacío: solo queda el suscriptor");
    let captura = Valor::con("captura", &puerta);
    let sub = r.state().subscribe(move |_| {
        let _ = &captura;
    });
    puerta.armada.store(true, SeqCst);
    let m = medir(
        "suscriptor con destructor lento",
        move || {
            let _ui = act_as_ui_thread();
            drop(r);
            thread::current().id()
        },
        || (),
    );
    assert!(m.antes);
    assert_ne!(llego.recv_timeout(TOPE).unwrap(), m.valor);
    drop(abrir);
    drop(sub);
}

// ───────────────────────── desmontaje de un Scope ─────────────────────────

#[test]
fn e40_desmontar_con_el_recurso_retenido_no_espera() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
    let mut retenido = Retenido::nuevo(&r);
    let m = medir("desmontar", || tarea.cancel_scope_dismounted(), || ());
    assert!(m.antes && m.valor && !retenido.esta_suelto());
    assert!(!tarea.cancel_scope_dismounted(), "una sola vez");
    drop(abrir);
    retenido.soltar();
    hasta("retorna", || tarea.is_finished());
    hasta("vuelve al último estable", || r.snapshot() == listo("A"));
    assert_eq!(tarea.outcome(), interrumpida(CancelReason::ScopeDismounted));
    assert!(!tarea.cancel(), "ya estaba decidida");
}

#[test]
fn e41_desmontar_una_en_cola_con_el_recurso_retenido() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("A");
    let tarea = banco.cargar(&r, |_| panic!("no debe correr"));
    let mut retenido = Retenido::nuevo(&r);
    let m = medir(
        "desmontar en cola",
        || tarea.cancel_scope_dismounted(),
        || (),
    );
    assert!(m.antes && m.valor);
    drop(ocupado);
    retenido.soltar();
    hasta("vuelve al último estable", || r.snapshot() == listo("A"));
    assert!(tarea.is_finished());
    assert_eq!(tarea.outcome(), interrumpida(CancelReason::ScopeDismounted));
    assert_eq!(r.failure(), None);
    banco.exigir_vacio();
}

/// La tarea se entera en el acto, aunque el recurso siga tomado.
#[test]
fn e45_la_tarea_ve_la_cancelacion_con_el_recurso_retenido() {
    let banco = Banco::nuevo(1);
    for soltar_el_ultimo in [true, false] {
        let r = banco.con_valor("A");
        let (arranco, espera) = mpsc::channel();
        let (visto, aviso) = mpsc::channel();
        let tarea = banco.cargar(&r, move |token| {
            let _ = arranco.send(());
            hasta("ve la cancelación", || token.is_cancelled());
            let _ = visto.send(token.check());
            Ok("A tardío".into())
        });
        espera.recv_timeout(TOPE).unwrap();
        let mut retenido = Retenido::nuevo(&r);
        let motivo = if soltar_el_ultimo {
            drop(r);
            CancelReason::OwnerDropped
        } else {
            assert!(tarea.cancel_scope_dismounted());
            CancelReason::ScopeDismounted
        };
        let lo_visto = aviso.recv_timeout(TOPE).expect("se entera");
        assert_eq!(lo_visto, Err(Interrupted::Cancelled(motivo)));
        assert!(!retenido.esta_suelto());
        retenido.soltar();
        hasta("retorna", || tarea.is_finished());
    }
}

/// La activa se desmonta y la que esperaba, de otra pantalla, corre después.
#[test]
fn e42_desmontar_la_activa_promueve_la_pendiente() {
    let banco = Banco::nuevo(1);
    let ocupado = banco.ocupar(1);
    let r = banco.con_valor("A");
    let activa = banco.cargar(&r, |_| Ok("de la pantalla cerrada".into()));
    drop(ocupado);
    hasta("termina", || activa.is_finished());
    let (activa, abrir) = banco.bloqueada(&r, "de la pantalla cerrada");
    let pendiente = banco.cargar(&r, |_| Ok("de la otra".into()));
    let mut retenido = Retenido::nuevo(&r);
    // Una carga nueva ya reemplazó a la activa: desmontarla no toca a la otra.
    let _ = activa.cancel_scope_dismounted();
    drop(abrir);
    retenido.soltar();
    hasta("corre", || pendiente.is_finished());
    assert_eq!(pendiente.outcome(), Some(TaskOutcome::Completed));
    assert_eq!(r.snapshot(), listo("de la otra"));
}

/// Desmontar dentro de un reductor: no puede escribir ninguna señal, y no entra en pánico.
#[test]
fn e43_desmontar_dentro_de_un_reductor() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let (tarea, abrir) = banco.bloqueada(&r, "A tardío");
    let _ = r
        .state()
        .update(|_| assert!(tarea.cancel_scope_dismounted()));
    hasta("vuelve al último estable", || r.snapshot() == listo("A"));
    drop(abrir);
    hasta("retorna", || tarea.is_finished());
    assert_eq!(r.snapshot(), listo("A"));
}

/// La tarea ya comprobó que su pantalla sigue montada y está por publicar.
#[test]
fn e44_desmontar_con_la_publicacion_empezada() {
    let banco = Banco::nuevo(1);
    let r = banco.con_valor("A");
    let puerta = banco.pausar(PausePoint::PublishAfterLatchCheck);
    let tarea = banco.cargar(&r, |_| Ok("A tardío".into()));
    puerta.wait_reached();
    assert!(tarea.cancel_scope_dismounted());
    test_support::clear();
    puerta.release();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(r.snapshot(), listo("A"));
    assert_eq!(tarea.outcome(), interrumpida(CancelReason::ScopeDismounted));
}
