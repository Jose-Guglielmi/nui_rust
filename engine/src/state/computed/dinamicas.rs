//! 014-B2.2 — dependencias que cambian de una evaluación a otra (ASYNC-036).
//!
//! Cada prueba registra primero el resultado observable y recién después consulta
//! diagnósticos. Las carreras se ordenan con compuertas dentro de `compute` o del
//! `PartialEq` del valor; ninguna depende de una pausa. Los plazos solo evitan que
//! un fallo cuelgue el binario.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicUsize;
use std::sync::{Barrier, OnceLock, Weak, mpsc};
use std::thread;
use std::time::Duration;

use super::*;
use crate::state::runtime::{DrainBudget, HOP_LIMIT, StateRuntime};
use crate::state::subscriber::Subscription;

const TOPE: Duration = Duration::from_secs(10);

/// Hub propio con su runtime: las pruebas corren en paralelo.
pub(super) struct Banco {
    pub(super) hub: Arc<ReactiveHub>,
    pub(super) runtime: StateRuntime,
}

impl Banco {
    pub(super) fn nuevo() -> Self {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        Self { hub, runtime }
    }

    pub(super) fn senal<V: Clone + PartialEq + Send + Sync + 'static>(&self, v: V) -> Signal<V> {
        Signal::new_in(v, Arc::clone(&self.hub))
    }

    /// Drena hasta el reposo y retorna cuántos drenajes hicieron falta.
    pub(super) fn drenar(&self) -> usize {
        for n in 0..=(HOP_LIMIT as usize + 8) {
            if !self.runtime.drain() && !self.runtime.has_pending() {
                return n;
            }
        }
        panic!("el runtime no alcanzó el reposo");
    }
}

/// `valor` lee `fuentes[selector]`; cuenta sus evaluaciones.
struct Selector {
    banco: Banco,
    selector: Signal<usize>,
    fuentes: Vec<Signal<i32>>,
    valor: Computed<i32>,
    evaluaciones: Arc<AtomicUsize>,
}

impl Selector {
    fn nuevo(iniciales: &[i32]) -> Self {
        let banco = Banco::nuevo();
        let selector = banco.senal(0_usize);
        let fuentes: Vec<_> = iniciales.iter().map(|v| banco.senal(*v)).collect();
        let evaluaciones = Arc::new(AtomicUsize::new(0));
        let valor = {
            let (selector, fuentes) = (selector.clone(), fuentes.clone());
            let evaluaciones = Arc::clone(&evaluaciones);
            Computed::new(move || {
                evaluaciones.fetch_add(1, Ordering::SeqCst);
                fuentes[selector.get()].get()
            })
        };
        Self {
            banco,
            selector,
            fuentes,
            valor,
            evaluaciones,
        }
    }

    fn elegir(&self, i: usize) {
        assert!(self.selector.set(i));
        self.banco.drenar();
    }

    fn cambiar(&self, i: usize, v: i32) {
        assert!(self.fuentes[i].set(v));
        self.banco.drenar();
    }

    fn evaluaciones(&self) -> usize {
        self.evaluaciones.load(Ordering::SeqCst)
    }

    fn suscriptores(&self) -> Vec<usize> {
        self.fuentes.iter().map(|s| s.subscriber_count()).collect()
    }
}

/// Detiene a quien la cruza hasta que la prueba lo suelte. Solo la primera vez
/// después de armarla.
#[derive(Clone)]
struct Compuerta(Arc<Mutex<Option<Armada>>>);

/// Extremos que usa quien cruza: avisa que llegó y espera permiso.
type Armada = (mpsc::Sender<()>, mpsc::Receiver<()>);

/// Lado de la prueba de una [`Compuerta`] armada.
struct Detenido {
    llego: mpsc::Receiver<()>,
    seguir: mpsc::Sender<()>,
}

impl Compuerta {
    fn nueva() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }

    fn armar(&self) -> Detenido {
        let ((aviso, llego), (seguir, espera)) = (mpsc::channel(), mpsc::channel());
        *tomar(&self.0) = Some((aviso, espera));
        Detenido { llego, seguir }
    }

    fn cruzar(&self) {
        let armada = tomar(&self.0).take();
        if let Some((aviso, espera)) = armada {
            aviso.send(()).unwrap();
            espera.recv_timeout(TOPE).expect("nadie abrió la compuerta");
        }
    }
}

impl Detenido {
    fn esperar(&self) {
        self.llego.recv_timeout(TOPE).expect("nadie llegó");
    }

    fn soltar(self) {
        self.seguir.send(()).unwrap();
    }
}

pub(super) fn tomar<V>(m: &Mutex<V>) -> std::sync::MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Entero cuya comparación cruza una compuerta: detiene a quien publica entre la
/// suscripción y la publicación.
#[derive(Clone)]
struct Lento(i32, Compuerta);

impl PartialEq for Lento {
    fn eq(&self, otro: &Self) -> bool {
        self.1.cruzar();
        self.0 == otro.0
    }
}

fn contar<V: Clone + PartialEq + Send + Sync + 'static>(
    senal: &Signal<V>,
) -> (Arc<AtomicUsize>, Subscription) {
    let n = Arc::new(AtomicUsize::new(0));
    let en_callback = Arc::clone(&n);
    let suscripcion = senal.subscribe(move |_| {
        en_callback.fetch_add(1, Ordering::SeqCst);
    });
    (n, suscripcion)
}

/// Tokens de las suscripciones instaladas: cambian solo si se vuelve a suscribir.
fn instaladas<T: Clone + PartialEq + Send + Sync + 'static>(c: &Computed<T>) -> BTreeSet<SubToken> {
    tomar(&c.inner.deps)
        .iter()
        .map(|dep| dep.subscription.token())
        .collect()
}

// ---------------------------------------------------------------- 1. Básicas

/// La reproducción de 014-B2 (`computed_dinamico.rs`): devolvía 10, 10 y 12.
#[test]
fn la_reproduccion_original_devuelve_10_11_y_12() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let valor = {
        let (usar_b, a, b) = (usar_b.clone(), a.clone(), b.clone());
        Computed::new(move || if usar_b.get() { b.get() } else { a.get() })
    };
    usar_b.set(true);
    banco.drenar();
    let primero = valor.get();
    b.set(11);
    banco.drenar();
    let segundo = valor.get();
    b.set(12);
    banco.drenar();
    assert_eq!((primero, segundo, valor.get()), (10, 11, 12));
}

/// A → B → A: al volver, el primer cambio de A también llega.
#[test]
fn al_volver_a_la_primera_fuente_tambien_llega_su_primer_cambio() {
    let s = Selector::nuevo(&[1, 10]);
    s.elegir(1);
    s.elegir(0);
    s.cambiar(0, 2);
    assert_eq!(s.valor.get(), 2);
}

#[test]
fn cada_fuente_de_tres_avisa_su_primer_cambio() {
    let s = Selector::nuevo(&[1, 10, 100]);
    let mut vistos = Vec::new();
    for i in [1, 2, 0] {
        s.elegir(i);
        vistos.push(s.valor.get());
        s.cambiar(i, 7 + i as i32);
        vistos.push(s.valor.get());
    }
    assert_eq!(vistos, [10, 8, 100, 9, 1, 7]);
}

/// Sin ninguna lectura del computed entre medio.
#[test]
fn ida_y_vuelta_sin_lecturas_intermedias() {
    let s = Selector::nuevo(&[1, 10]);
    s.elegir(1);
    s.elegir(0);
    s.cambiar(0, 2);
    s.elegir(1);
    s.cambiar(1, 11);
    assert_eq!(s.valor.get(), 11);
}

/// Varios cambios de selector en un drenaje se consolidan: cuenta el último.
#[test]
fn varios_cambios_de_selector_en_un_drenaje() {
    let s = Selector::nuevo(&[1, 10, 100]);
    for i in [1, 2, 0, 2] {
        s.selector.set(i);
    }
    s.banco.drenar();
    s.cambiar(2, 101);
    assert_eq!(s.valor.get(), 101);
    assert_eq!(s.suscriptores(), [0, 0, 1]);
}

/// El selector y la fuente nueva cambian antes del mismo drenaje, en los dos órdenes.
#[test]
fn selector_y_fuente_cambian_en_el_mismo_drenaje() {
    for selector_primero in [true, false] {
        let s = Selector::nuevo(&[1, 10]);
        if selector_primero {
            s.selector.set(1);
            s.fuentes[1].set(11);
        } else {
            s.fuentes[1].set(11);
            s.selector.set(1);
        }
        s.banco.drenar();
        let primero = s.valor.get();
        s.cambiar(1, 12);
        assert_eq!((primero, s.valor.get()), (11, 12), "{selector_primero}");
    }
}

#[test]
fn dos_cambios_seguidos_de_la_fuente_nueva() {
    let s = Selector::nuevo(&[1, 10]);
    s.elegir(1);
    s.cambiar(1, 11);
    let primero = s.valor.get();
    s.cambiar(1, 12);
    assert_eq!((primero, s.valor.get()), (11, 12));
}

/// Una lectura condicional desaparece y vuelve a aparecer.
#[test]
fn una_dependencia_desaparece_y_vuelve() {
    let banco = Banco::nuevo();
    let (con_extra, base, extra) = (banco.senal(true), banco.senal(1), banco.senal(10));
    let total = {
        let (con_extra, base, extra) = (con_extra.clone(), base.clone(), extra.clone());
        Computed::new(move || base.get() + if con_extra.get() { extra.get() } else { 0 })
    };
    con_extra.set(false);
    banco.drenar();
    let sin = total.get();
    extra.set(20);
    banco.drenar();
    let sin_tras_cambio = total.get();
    con_extra.set(true);
    banco.drenar();
    let con = total.get();
    extra.set(30);
    banco.drenar();
    assert_eq!((sin, sin_tras_cambio, con, total.get()), (1, 1, 21, 31));
    assert_eq!(extra.subscriber_count(), 1);
}

/// Si una evaluación no lee ninguna señal, el valor queda fijo y no retiene nada.
#[test]
fn deja_de_leer_todas_sus_dependencias() {
    let banco = Banco::nuevo();
    let a = banco.senal(1);
    let apagado = Arc::new(AtomicBool::new(false));
    let evaluaciones = Arc::new(AtomicUsize::new(0));
    let valor = {
        let (a, apagado, evaluaciones) = (a.clone(), apagado.clone(), evaluaciones.clone());
        Computed::new(move || {
            evaluaciones.fetch_add(1, Ordering::SeqCst);
            if apagado.load(Ordering::SeqCst) {
                -1
            } else {
                a.get()
            }
        })
    };
    apagado.store(true, Ordering::SeqCst);
    a.set(2);
    banco.drenar();
    assert_eq!(valor.get(), -1);
    for v in 3..10 {
        a.set(v);
        banco.drenar();
    }
    assert_eq!(evaluaciones.load(Ordering::SeqCst), 2, "nadie lo despierta");
    assert_eq!((a.subscriber_count(), valor.dependency_count()), (0, 0));
}

/// Las fuentes salen de una colección que también es reactiva.
#[test]
fn fuentes_elegidas_por_una_coleccion_dinamica() {
    let banco = Banco::nuevo();
    let visibles = banco.senal(vec![0_usize, 1]);
    let pedidos: Vec<_> = (0..5).map(|i| banco.senal(i)).collect();
    let total = {
        let (visibles, pedidos) = (visibles.clone(), pedidos.clone());
        Computed::new(move || {
            visibles
                .get()
                .iter()
                .map(|i| pedidos[*i].get())
                .sum::<i32>()
        })
    };
    visibles.set(vec![1, 3, 4]);
    banco.drenar();
    let antes = total.get();
    pedidos[3].set(30);
    banco.drenar();
    let con_tres = total.get();
    pedidos[4].set(40);
    banco.drenar();
    assert_eq!((antes, con_tres, total.get()), (8, 35, 71));
    let suscriptores: Vec<_> = pedidos.iter().map(|p| p.subscriber_count()).collect();
    assert_eq!(suscriptores, [0, 1, 0, 1, 1]);
}

/// Cambiar de fuente sin cambiar el resultado no publica, pero sí sigue a la nueva.
#[test]
fn dos_fuentes_con_el_mismo_valor() {
    let s = Selector::nuevo(&[5, 5]);
    let (avisos, _s) = contar(&s.valor);
    s.elegir(1);
    assert_eq!(avisos.load(Ordering::SeqCst), 0, "el resultado no cambió");
    s.cambiar(1, 6);
    assert_eq!((s.valor.get(), avisos.load(Ordering::SeqCst)), (6, 1));
}

/// Leer dos veces la misma señal es una dependencia, también al cambiar de fuente.
#[test]
fn leer_dos_veces_la_misma_senal() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let doble = {
        let (usar_b, a, b) = (usar_b.clone(), a.clone(), b.clone());
        Computed::new(move || {
            let fuente = if usar_b.get() { &b } else { &a };
            fuente.get() + fuente.get()
        })
    };
    usar_b.set(true);
    banco.drenar();
    b.set(11);
    banco.drenar();
    assert_eq!(doble.get(), 22);
    assert_eq!((a.subscriber_count(), b.subscriber_count()), (0, 1));
    assert_eq!(doble.dependency_count(), 2);
}

/// Con y sin suscriptores externos el valor es el mismo; el suscriptor recibe un
/// aviso por cambio.
#[test]
fn con_y_sin_suscriptores_externos() {
    for con_suscriptor in [false, true] {
        let s = Selector::nuevo(&[1, 10]);
        let suscriptor = con_suscriptor.then(|| contar(&s.valor));
        s.elegir(1);
        s.cambiar(1, 11);
        assert_eq!(s.valor.get(), 11, "con suscriptor: {con_suscriptor}");
        if let Some((avisos, _s)) = suscriptor {
            assert_eq!(avisos.load(Ordering::SeqCst), 2, "10 y 11");
        }
    }
}

/// `get()`, `signal()`, `Deref` y un clon ven lo mismo tras el primer cambio.
#[test]
fn todas_las_lecturas_ven_el_primer_cambio() {
    let s = Selector::nuevo(&[1, 10]);
    let clon = s.valor.clone();
    s.elegir(1);
    s.cambiar(1, 11);
    let por_deref: &Signal<i32> = &s.valor;
    assert_eq!(
        (
            s.valor.get(),
            s.valor.signal().get(),
            por_deref.with(|v| *v),
            clon.get()
        ),
        (11, 11, 11, 11)
    );
}

/// Consultar diagnósticos no cambia valores, evaluaciones ni suscripciones.
#[test]
fn consultar_las_dependencias_no_cambia_nada() {
    let recorrido = |consultar: bool| {
        let s = Selector::nuevo(&[1, 10, 100]);
        let mut vistos = Vec::new();
        for i in [1, 0, 2, 1] {
            s.elegir(i);
            if consultar {
                assert_eq!(s.valor.dependency_count(), 2);
                let _ = format!("{:?}", s.valor);
            }
            s.cambiar(i, s.fuentes[i].get() + 1);
            vistos.push((s.valor.get(), s.evaluaciones(), s.suscriptores()));
        }
        vistos
    };
    assert_eq!(recorrido(true), recorrido(false));
}

/// La fuente retirada deja de provocar evaluaciones enseguida.
#[test]
fn una_fuente_retirada_deja_de_avisar() {
    let s = Selector::nuevo(&[1, 10]);
    s.elegir(1);
    let antes = s.evaluaciones();
    for v in 2..12 {
        s.cambiar(0, v);
    }
    assert_eq!(s.evaluaciones(), antes, "A ya no se lee");
    assert_eq!(s.suscriptores(), [0, 1]);
}

/// Un cambio de la fuente nueva cuesta una evaluación, igual que una estática.
#[test]
fn el_primer_cambio_cuesta_una_sola_evaluacion() {
    let s = Selector::nuevo(&[1, 10]);
    assert_eq!(s.evaluaciones(), 1);
    s.elegir(1);
    assert_eq!(s.evaluaciones(), 2);
    s.cambiar(1, 11);
    assert_eq!((s.valor.get(), s.evaluaciones()), (11, 3));
}

// ------------------------------------------------- 2. Cambios de generación

/// Cambiar una dependencia de cien no vuelve a suscribir las otras noventa y nueve.
#[test]
fn cambiar_una_de_cien_no_toca_las_demas() {
    let banco = Banco::nuevo();
    let ultima = banco.senal(99_usize);
    let fuentes: Vec<_> = (0..101).map(|i| banco.senal(i)).collect();
    let suma = {
        let (ultima, fuentes) = (ultima.clone(), fuentes.clone());
        Computed::new(move || {
            fuentes[..99].iter().map(Signal::get).sum::<i32>() + fuentes[ultima.get()].get()
        })
    };
    let antes = instaladas(&suma);
    ultima.set(100);
    banco.drenar();
    fuentes[100].set(1000);
    banco.drenar();
    assert_eq!(suma.get(), (0..99).sum::<i32>() + 1000);
    let despues = instaladas(&suma);
    assert_eq!(despues.len(), 101);
    assert_eq!(antes.intersection(&despues).count(), 100, "solo una nueva");
    assert_eq!(fuentes[99].subscriber_count(), 0);
}

/// Leer lo mismo en otro orden no toca las suscripciones.
#[test]
fn otro_orden_de_lectura_no_vuelve_a_suscribir() {
    let banco = Banco::nuevo();
    let (al_reves, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let valor = {
        let (al_reves, a, b) = (al_reves.clone(), a.clone(), b.clone());
        Computed::new(move || {
            if al_reves.get() {
                b.get() - a.get()
            } else {
                a.get() - b.get()
            }
        })
    };
    let antes = instaladas(&valor);
    al_reves.set(true);
    banco.drenar();
    a.set(2);
    banco.drenar();
    assert_eq!(valor.get(), 8);
    assert_eq!(instaladas(&valor), antes);
}

/// Mil cambios de selector: nunca hay más suscripciones que dependencias.
#[test]
fn mil_cambios_de_selector_no_acumulan_suscripciones() {
    let s = Selector::nuevo(&[0; 7]);
    for n in 1..=1000_i32 {
        let i = n as usize % 7;
        s.elegir(i);
        s.cambiar(i, n);
        assert_eq!(s.valor.get(), n);
        assert_eq!(s.suscriptores().iter().sum::<usize>(), 1);
    }
    assert_eq!(s.evaluaciones(), 2001, "una por cambio");
    assert_eq!(s.valor.dependency_count(), 2);
}

/// Una señal distinta en cada evaluación: la anterior se libera.
#[test]
fn una_senal_nueva_por_evaluacion_no_se_acumula() {
    let banco = Banco::nuevo();
    let base = banco.senal(0);
    let creadas: Arc<Mutex<Vec<Signal<i32>>>> = Arc::default();
    let valor = {
        let (base, creadas, hub) = (base.clone(), Arc::clone(&creadas), Arc::clone(&banco.hub));
        Computed::new(move || {
            let propia = Signal::new_in(base.get(), Arc::clone(&hub));
            tomar(&creadas).push(propia.clone());
            propia.get()
        })
    };
    for n in 1..=100 {
        base.set(n);
        banco.drenar();
        assert_eq!(valor.get(), n);
    }
    let creadas = std::mem::take(&mut *tomar(&creadas));
    let suscriptores: usize = creadas.iter().map(Signal::subscriber_count).sum();
    assert_eq!((creadas.len(), suscriptores), (101, 1), "solo la vigente");
    assert_eq!(valor.dependency_count(), 2);
    let debiles: Vec<_> = creadas.iter().map(Signal::downgrade).collect();
    drop(creadas);
    assert!(debiles.iter().all(|w| w.upgrade().is_none()));
}

/// Condiciones anidadas: cada rama trae sus propias señales.
#[test]
fn dependencias_condicionales_anidadas() {
    let banco = Banco::nuevo();
    let (x, y) = (banco.senal(false), banco.senal(false));
    let hojas: Vec<_> = (0..4).map(|i| banco.senal(i * 10)).collect();
    let valor = {
        let (x, y, hojas) = (x.clone(), y.clone(), hojas.clone());
        Computed::new(move || match (x.get(), x.get() && y.get()) {
            (false, _) => hojas[0].get(),
            (true, false) => hojas[1].get() + hojas[2].get(),
            (true, true) => hojas[3].get(),
        })
    };
    let mut vistos = Vec::new();
    x.set(true);
    banco.drenar();
    hojas[2].set(21);
    banco.drenar();
    vistos.push(valor.get());
    y.set(true);
    banco.drenar();
    hojas[3].set(31);
    banco.drenar();
    vistos.push(valor.get());
    x.set(false);
    banco.drenar();
    hojas[0].set(1);
    banco.drenar();
    vistos.push(valor.get());
    assert_eq!(vistos, [31, 31, 1]);
    assert_eq!(y.subscriber_count(), 0, "`y` no se lee con `x` en falso");
}

/// La fuente que avisa es la que deja de leerse: se da de baja dentro de su propio
/// callback y no se bloquea.
#[test]
fn la_fuente_que_avisa_deja_de_ser_dependencia() {
    let banco = Banco::nuevo();
    let (a, b) = (banco.senal(1), banco.senal(10));
    let agotada = Arc::new(AtomicBool::new(false));
    let valor = {
        let (a, b, agotada) = (a.clone(), b.clone(), Arc::clone(&agotada));
        Computed::new(move || {
            if agotada.load(Ordering::SeqCst) {
                b.get()
            } else {
                a.get()
            }
        })
    };
    agotada.store(true, Ordering::SeqCst);
    a.set(2);
    banco.drenar();
    assert_eq!(valor.get(), 10);
    b.set(11);
    banco.drenar();
    assert_eq!(valor.get(), 11);
    assert_eq!((a.subscriber_count(), b.subscriber_count()), (0, 1));
}

/// Una fuente se agrega durante su propia notificación, desde otro suscriptor.
#[test]
fn una_fuente_se_agrega_durante_su_propia_notificacion() {
    let s = Selector::nuevo(&[1, 10]);
    let _refresca = {
        let (selector, valor) = (s.selector.clone(), s.valor.clone());
        s.fuentes[1].subscribe(move |_| {
            selector.set(1);
            let _ = valor.refresh();
        })
    };
    s.cambiar(1, 11);
    let primero = s.valor.get();
    s.cambiar(1, 12);
    assert_eq!((primero, s.valor.get()), (11, 12));
}

/// Un presupuesto de una invocación por drenaje corta entregas a la mitad; el
/// resultado final es el mismo.
#[test]
fn con_el_presupuesto_minimo_converge_igual() {
    let banco = Banco::nuevo();
    banco.runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1),
        max_duration: None,
    });
    let selector = banco.senal(0_usize);
    let fuentes: Vec<_> = (0..3).map(|i| banco.senal(i * 100)).collect();
    let lectores: Vec<_> = (0..8)
        .map(|k| {
            let (selector, fuentes) = (selector.clone(), fuentes.clone());
            Computed::new(move || fuentes[(selector.get() + k) % 3].get())
        })
        .collect();
    for vuelta in 1..4 {
        selector.set(vuelta % 3);
        // Con la entrega del selector a medias, cambian las fuentes.
        assert!(banco.runtime.drain());
        for (i, fuente) in fuentes.iter().enumerate() {
            fuente.set(vuelta as i32 * 1000 + i as i32);
        }
        banco.drenar();
        for (k, lector) in lectores.iter().enumerate() {
            let esperado = vuelta as i32 * 1000 + ((vuelta + k) % 3) as i32;
            assert_eq!(lector.get(), esperado, "vuelta {vuelta}, lector {k}");
        }
    }
}

// ---------------------------------------------------------- 3. Concurrencia

/// Un computed que cruza una compuerta después de leer, para evaluarlo desde otro
/// hilo. El selector no es una señal: lo único que puede despertarlo es la fuente.
struct Carrera {
    banco: Banco,
    usar_b: Arc<AtomicBool>,
    a: Signal<i32>,
    b: Signal<i32>,
    tras_leer: Compuerta,
    valor: Computed<i32>,
}

impl Carrera {
    fn nueva() -> Self {
        let banco = Banco::nuevo();
        let (a, b) = (banco.senal(1), banco.senal(10));
        let (usar_b, tras_leer) = (Arc::new(AtomicBool::new(false)), Compuerta::nueva());
        let valor = {
            let (a, b) = (a.clone(), b.clone());
            let (usar_b, tras_leer) = (Arc::clone(&usar_b), tras_leer.clone());
            Computed::new(move || {
                let v = if usar_b.load(Ordering::SeqCst) {
                    b.get()
                } else {
                    a.get()
                };
                tras_leer.cruzar();
                v
            })
        };
        Self {
            banco,
            usar_b,
            a,
            b,
            tras_leer,
            valor,
        }
    }

    /// Pasa a leer `b` evaluando en otro hilo, que queda detenido después de leer y
    /// antes de suscribirse. `en_medio` corre con ese hilo detenido.
    fn pasar_a_b(&self, en_medio: impl FnOnce()) {
        let detenido = self.tras_leer.armar();
        self.usar_b.store(true, Ordering::SeqCst);
        thread::scope(|s| {
            s.spawn(|| {
                let _ = self.valor.refresh();
            });
            detenido.esperar();
            en_medio();
            detenido.soltar();
        });
    }
}

/// El caso crítico: `b` cambia y su aviso se entrega entre la lectura y la
/// suscripción. Nadie vuelve a tocar nada.
#[test]
fn cambia_entre_la_lectura_y_la_suscripcion() {
    let c = Carrera::nueva();
    c.pasar_a_b(|| {
        c.b.set(11);
        c.banco.drenar();
    });
    c.banco.drenar();
    assert_eq!(c.valor.get(), 11);
}

/// Lo mismo durante la construcción: `Computed::new` en un hilo cualquiera.
#[test]
fn cambia_mientras_se_construye() {
    let banco = Banco::nuevo();
    let b = banco.senal(10);
    let tras_leer = Compuerta::nueva();
    let detenido = tras_leer.armar();
    let valor = thread::scope(|s| {
        let construye = s.spawn(|| {
            let (b, tras_leer) = (b.clone(), tras_leer.clone());
            Computed::new(move || {
                let v = b.get();
                tras_leer.cruzar();
                v
            })
        });
        detenido.esperar();
        b.set(11);
        banco.drenar();
        detenido.soltar();
        construye.join().unwrap()
    });
    banco.drenar();
    assert_eq!(valor.get(), 11);
}

/// Con la app dormida y sin nada más en la cola, el aviso propio tiene que
/// despertarla: si no, el valor viejo queda en pantalla hasta otro evento.
#[test]
fn el_aviso_propio_despierta_a_la_app() {
    let banco = Banco::nuevo();
    let b = banco.senal(10);
    let tras_leer = Compuerta::nueva();
    let detenido = tras_leer.armar();
    let despertares = Arc::new(AtomicUsize::new(0));
    let valor = thread::scope(|s| {
        let construye = s.spawn(|| {
            let (b, tras_leer) = (b.clone(), tras_leer.clone());
            Computed::new(move || {
                let v = b.get();
                tras_leer.cruzar();
                v
            })
        });
        detenido.esperar();
        b.set(11);
        banco.drenar();
        let cuenta = Arc::clone(&despertares);
        banco.runtime.set_wake(Arc::new(move || {
            cuenta.fetch_add(1, Ordering::SeqCst);
        }));
        detenido.soltar();
        construye.join().unwrap()
    });
    assert_eq!(despertares.load(Ordering::SeqCst), 1);
    banco.drenar();
    assert_eq!(valor.get(), 11);
}

#[test]
fn dos_cambios_entre_la_lectura_y_la_suscripcion() {
    let c = Carrera::nueva();
    c.pasar_a_b(|| {
        for v in [11, 12] {
            c.b.set(v);
            c.banco.drenar();
        }
    });
    c.banco.drenar();
    assert_eq!(c.valor.get(), 12);
}

/// La fuente nueva se lee dos veces y cambia en el medio: cuenta la primera lectura, que
/// es la que usó el resultado.
#[test]
fn cambia_entre_dos_lecturas_de_la_misma_fuente() {
    let banco = Banco::nuevo();
    let b = banco.senal(10);
    let entre_lecturas = Compuerta::nueva();
    let detenido = entre_lecturas.armar();
    let valor = thread::scope(|s| {
        let construye = s.spawn(|| {
            let (b, entre_lecturas) = (b.clone(), entre_lecturas.clone());
            Computed::new(move || {
                let v = b.get();
                entre_lecturas.cruzar();
                let _ = b.get();
                v
            })
        });
        detenido.esperar();
        b.set(11);
        banco.drenar();
        detenido.soltar();
        construye.join().unwrap()
    });
    banco.drenar();
    assert_eq!(valor.get(), 11);
}

/// `b` va y vuelve al valor leído: la versión cambió, el valor final es correcto y
/// el siguiente cambio llega.
#[test]
fn ida_y_vuelta_del_valor_entre_la_lectura_y_la_suscripcion() {
    let c = Carrera::nueva();
    c.pasar_a_b(|| {
        for v in [11, 10] {
            c.b.set(v);
            c.banco.drenar();
        }
    });
    c.banco.drenar();
    let primero = c.valor.get();
    c.b.set(13);
    c.banco.drenar();
    assert_eq!((primero, c.valor.get()), (10, 13));
}

/// El aviso queda en la cola: llega solo, sin una evaluación adicional.
#[test]
fn un_aviso_que_sigue_en_la_cola_no_repite_la_evaluacion() {
    let banco = Banco::nuevo();
    let b = banco.senal(10);
    let evaluaciones = Arc::new(AtomicUsize::new(0));
    let valor = {
        let (b, evaluaciones) = (b.clone(), Arc::clone(&evaluaciones));
        Computed::new(move || {
            // La primera evaluación escribe lo que acaba de leer.
            let v = b.get();
            if evaluaciones.fetch_add(1, Ordering::SeqCst) == 0 {
                b.set(11);
            }
            v
        })
    };
    banco.drenar();
    assert_eq!(valor.get(), 11);
    assert_eq!(evaluaciones.load(Ordering::SeqCst), 2);
}

/// `b` cambia con la suscripción instalada y el valor todavía sin publicar.
#[test]
fn cambia_entre_la_suscripcion_y_la_publicacion() {
    let banco = Banco::nuevo();
    let (a, b) = (banco.senal(1), banco.senal(10));
    let (usar_b, al_comparar) = (Arc::new(AtomicBool::new(false)), Compuerta::nueva());
    let valor = {
        let (a, b) = (a.clone(), b.clone());
        let (usar_b, al_comparar) = (Arc::clone(&usar_b), al_comparar.clone());
        Computed::new(move || {
            let v = if usar_b.load(Ordering::SeqCst) {
                b.get()
            } else {
                a.get()
            };
            Lento(v, al_comparar.clone())
        })
    };
    let detenido = al_comparar.armar();
    usar_b.store(true, Ordering::SeqCst);
    thread::scope(|s| {
        s.spawn(|| {
            let _ = valor.refresh();
        });
        detenido.esperar();
        b.set(11);
        banco.drenar();
        detenido.soltar();
    });
    banco.drenar();
    assert_eq!(valor.get().0, 11);
}

/// También con dependencias fijas: un aviso que llega mientras otro hilo evalúa no
/// se pierde.
#[test]
fn un_aviso_durante_otra_evaluacion_no_se_pierde() {
    let c = Carrera::nueva();
    let detenido = c.tras_leer.armar();
    thread::scope(|s| {
        s.spawn(|| {
            let _ = c.valor.refresh();
        });
        detenido.esperar();
        c.a.set(2);
        c.banco.drenar();
        detenido.soltar();
    });
    c.banco.drenar();
    assert_eq!(c.valor.get(), 2);
}

/// La fuente nueva cambia mientras se retira la anterior, que también cambia.
#[test]
fn cambian_la_fuente_nueva_y_la_retirada() {
    let c = Carrera::nueva();
    c.pasar_a_b(|| {
        c.a.set(2);
        c.b.set(11);
        c.banco.drenar();
        c.a.set(3);
    });
    c.banco.drenar();
    assert_eq!(c.valor.get(), 11);
    assert_eq!((c.a.subscriber_count(), c.b.subscriber_count()), (0, 1));
}

/// Desechar durante una evaluación: el valor queda fijo y no quedan suscripciones.
#[test]
fn desechar_durante_la_evaluacion_no_deja_suscripciones() {
    let c = Carrera::nueva();
    c.pasar_a_b(|| c.valor.dispose());
    c.b.set(11);
    c.banco.drenar();
    assert_eq!(c.valor.get(), 1, "congelado en el último valor publicado");
    assert_eq!((c.a.subscriber_count(), c.b.subscriber_count()), (0, 0));
    assert_eq!(c.valor.dependency_count(), 0);
}

/// El último handle se suelta con una entrega evaluando en otro hilo.
#[test]
fn soltar_el_ultimo_handle_durante_una_entrega() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let (tras_leer, testigo) = (Compuerta::nueva(), Arc::new(()));
    let valor = {
        let (usar_b, a, b) = (usar_b.clone(), a.clone(), b.clone());
        let (tras_leer, testigo) = (tras_leer.clone(), Arc::clone(&testigo));
        Computed::new(move || {
            let _ = &testigo;
            let v = if usar_b.get() { b.get() } else { a.get() };
            tras_leer.cruzar();
            v
        })
    };
    let detenido = tras_leer.armar();
    usar_b.set(true);
    thread::scope(|s| {
        s.spawn(|| banco.drenar());
        detenido.esperar();
        drop(valor);
        detenido.soltar();
    });
    assert_eq!(Arc::strong_count(&testigo), 1, "la closure se liberó");
    assert_eq!(
        (
            a.subscriber_count(),
            b.subscriber_count(),
            usar_b.subscriber_count()
        ),
        (0, 0, 0)
    );
}

/// Muchos hilos escriben selector y fuentes mientras otro drena y otro refresca.
/// Al parar, el valor coincide con el cálculo directo.
#[test]
fn escritores_concurrentes_convergen() {
    for vuelta in 0..60_i32 {
        let s = Selector::nuevo(&[0, 0, 0]);
        let (inicio, listos) = (Barrier::new(5), AtomicUsize::new(0));
        thread::scope(|hilos| {
            for h in 0..3_i32 {
                let (s, inicio, listos) = (&s, &inicio, &listos);
                hilos.spawn(move || {
                    inicio.wait();
                    for n in 0..40 {
                        s.selector.set(((n + h) % 3) as usize);
                        s.fuentes[((n * h + vuelta) % 3) as usize].set(n * 10 + h);
                    }
                    listos.fetch_add(1, Ordering::SeqCst);
                });
            }
            hilos.spawn(|| {
                inicio.wait();
                while listos.load(Ordering::SeqCst) < 3 {
                    let _ = s.valor.refresh();
                }
            });
            inicio.wait();
            while listos.load(Ordering::SeqCst) < 3 {
                s.banco.runtime.drain();
            }
        });
        s.banco.drenar();
        let esperado = s.fuentes[s.selector.get()].get();
        assert_eq!(s.valor.get(), esperado, "vuelta {vuelta}");
        assert_eq!(s.suscriptores().iter().sum::<usize>(), 1);
    }
}

/// Cien computed comparten el selector y la fuente nueva.
#[test]
fn cien_computed_pasan_a_la_misma_fuente() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let todos: Vec<_> = (0..100)
        .map(|k| {
            let (usar_b, a, b) = (usar_b.clone(), a.clone(), b.clone());
            Computed::new(move || k + if usar_b.get() { b.get() } else { a.get() })
        })
        .collect();
    usar_b.set(true);
    banco.drenar();
    b.set(11);
    banco.drenar();
    assert!(todos.iter().zip(0..).all(|(c, k)| c.get() == k + 11));
    assert_eq!((a.subscriber_count(), b.subscriber_count()), (0, 100));
}

/// Un suscriptor de `b` detenido en su callback no impide que otro hilo se suscriba
/// a `b` ni que retire `a`.
#[test]
fn un_suscriptor_lento_no_bloquea_el_cambio_de_fuente() {
    let c = Carrera::nueva();
    let en_callback = Compuerta::nueva();
    let _lento = {
        let en_callback = en_callback.clone();
        c.b.subscribe(move |_| en_callback.cruzar())
    };
    let detenido = en_callback.armar();
    c.b.set(11);
    thread::scope(|s| {
        s.spawn(|| c.banco.drenar());
        detenido.esperar();
        // Con la entrega de `b` en curso en el otro hilo.
        c.usar_b.store(true, Ordering::SeqCst);
        assert_eq!(c.valor.refresh(), 11);
        detenido.soltar();
    });
    c.b.set(12);
    c.banco.drenar();
    assert_eq!(c.valor.get(), 12);
}

/// Un pánico al evaluar la fuente nueva durante una entrega desecha el computed
/// completo (D-R03-14), sin suscripciones a ninguna de las dos.
#[test]
fn un_panico_al_leer_la_fuente_nueva_desecha_el_computed() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let valor = {
        let (usar_b, a, b) = (usar_b.clone(), a.clone(), b.clone());
        Computed::new(move || {
            if usar_b.get() {
                let _ = b.get();
                std::panic::resume_unwind(Box::new("sintético"));
            }
            a.get()
        })
    };
    usar_b.set(true);
    banco.drenar();
    assert_eq!(valor.get(), 1);
    assert_eq!(
        (
            usar_b.subscriber_count(),
            a.subscriber_count(),
            b.subscriber_count()
        ),
        (0, 0, 0)
    );
}

/// Un pánico en `refresh()` llega a quien llama; el computed conserva sus
/// dependencias y un aviso que llegó durante esa evaluación no se pierde.
#[test]
fn un_panico_en_refresh_no_pierde_el_aviso_que_llego_en_medio() {
    let banco = Banco::nuevo();
    let a = banco.senal(1);
    let (tras_leer, fallar) = (Compuerta::nueva(), Arc::new(AtomicBool::new(false)));
    let valor = {
        let (a, tras_leer, fallar) = (a.clone(), tras_leer.clone(), Arc::clone(&fallar));
        Computed::new(move || {
            let v = a.get();
            tras_leer.cruzar();
            if fallar.swap(false, Ordering::SeqCst) {
                std::panic::resume_unwind(Box::new("sintético"));
            }
            v
        })
    };
    let detenido = tras_leer.armar();
    fallar.store(true, Ordering::SeqCst);
    thread::scope(|s| {
        let refresca = s.spawn(|| {
            let _ = valor.refresh();
        });
        detenido.esperar();
        a.set(2);
        banco.drenar();
        detenido.soltar();
        assert!(refresca.join().is_err(), "el pánico llega a quien llama");
    });
    banco.drenar();
    assert_eq!(valor.get(), 2);
    a.set(3);
    banco.drenar();
    assert_eq!(valor.get(), 3);
}

// ------------------------------------------------------------ 4. Encadenados

/// Señal → computed con selección → computed → suscriptor.
#[test]
fn una_cadena_propaga_el_primer_cambio_hasta_el_final() {
    let s = Selector::nuevo(&[1, 10]);
    let texto = {
        let valor = s.valor.clone();
        Computed::new(move || format!("total: {}", valor.get()))
    };
    let vistos: Arc<Mutex<Vec<String>>> = Arc::default();
    let _s = {
        let vistos = Arc::clone(&vistos);
        texto.subscribe(move |t: &String| tomar(&vistos).push(t.clone()))
    };
    s.elegir(1);
    s.cambiar(1, 11);
    assert_eq!(*tomar(&vistos), ["total: 10", "total: 11"]);
}

/// Diamante con una rama dinámica: A → (B, C) → D.
#[test]
fn diamante_con_una_rama_dinamica() {
    let s = Selector::nuevo(&[1, 10]);
    let doble = {
        let base = s.fuentes[0].clone();
        Computed::new(move || base.get() * 2)
    };
    let suma = {
        let (valor, doble) = (s.valor.clone(), doble.clone());
        Computed::new(move || valor.get() + doble.get())
    };
    s.elegir(1);
    s.cambiar(1, 11);
    let primero = suma.get();
    s.cambiar(0, 5);
    let segundo = suma.get();
    s.elegir(0);
    s.cambiar(0, 6);
    assert_eq!((primero, segundo, suma.get()), (13, 21, 18));
}

/// Un computed elige entre otros dos computed.
#[test]
fn un_computed_que_elige_entre_computed() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let derivado = |s: &Signal<i32>| {
        let s = s.clone();
        Computed::new(move || s.get() * 100)
    };
    let (da, db) = (derivado(&a), derivado(&b));
    let elegido = {
        let (usar_b, da, db) = (usar_b.clone(), da.clone(), db.clone());
        Computed::new(move || if usar_b.get() { db.get() } else { da.get() })
    };
    usar_b.set(true);
    banco.drenar();
    b.set(11);
    banco.drenar();
    assert_eq!(elegido.get(), 1100);
    assert_eq!((da.subscriber_count(), db.subscriber_count()), (0, 1));
}

/// Cada nivel elige su fuente: el cambio atraviesa cuarenta niveles.
#[test]
fn seleccion_en_cada_nivel_de_una_cadena_larga() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let mut niveles: Vec<Computed<i32>> = Vec::new();
    for _ in 0..40 {
        let (usar_b, a, b) = (usar_b.clone(), a.clone(), b.clone());
        let anterior = niveles.last().cloned();
        niveles.push(Computed::new(move || {
            let propia = if usar_b.get() { b.get() } else { a.get() };
            anterior.as_ref().map_or(0, |c| c.get()) + propia
        }));
    }
    usar_b.set(true);
    banco.drenar();
    let primero = niveles[39].get();
    b.set(11);
    let drenajes = banco.drenar();
    assert_eq!((primero, niveles[39].get()), (400, 440));
    assert!(drenajes <= 41, "a lo sumo un drenaje por nivel: {drenajes}");
}

/// Diez diamantes en serie: las evaluaciones crecen con los niveles, no al doble por
/// nivel.
#[test]
fn diamantes_en_serie_no_multiplican_las_evaluaciones() {
    const NIVELES: usize = 10;
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1_i64), banco.senal(10_i64));
    let evaluaciones = Arc::new(AtomicUsize::new(0));
    let derivar = |f: Box<dyn Fn() -> i64 + Send + Sync>| {
        let evaluaciones = Arc::clone(&evaluaciones);
        Computed::new(move || {
            evaluaciones.fetch_add(1, Ordering::SeqCst);
            f()
        })
    };
    let mut punta = {
        let (usar_b, b) = (usar_b.clone(), b.clone());
        derivar(Box::new(
            move || if usar_b.get() { b.get() } else { a.get() },
        ))
    };
    for _ in 0..NIVELES {
        let (p, q) = (punta.clone(), punta.clone());
        let izq = derivar(Box::new(move || p.get() + 1));
        let der = derivar(Box::new(move || q.get() + 2));
        punta = derivar(Box::new(move || izq.get() + der.get()));
    }
    let esperado = |v: i64| (0..NIVELES).fold(v, |v, _| 2 * v + 3);
    usar_b.set(true);
    banco.drenar();
    let antes = evaluaciones.load(Ordering::SeqCst);
    b.set(11);
    banco.drenar();
    assert_eq!(punta.get(), esperado(11));
    // Por nivel: las dos ramas y, a lo sumo, una evaluación de la unión por rama.
    let hechas = evaluaciones.load(Ordering::SeqCst) - antes;
    assert!(hechas <= 1 + NIVELES * 4, "{hechas}");
}

/// Cambian a la vez el selector y todas las fuentes: el resultado final es correcto y
/// cada aviso cuesta a lo sumo una evaluación.
#[test]
fn cambian_a_la_vez_el_selector_y_las_fuentes() {
    let s = Selector::nuevo(&[1, 10, 100]);
    let antes = s.evaluaciones();
    s.selector.set(2);
    for (i, f) in s.fuentes.iter().enumerate() {
        f.set(1000 + i as i32);
    }
    s.banco.drenar();
    assert_eq!(s.valor.get(), 1002);
    assert!(
        s.evaluaciones() - antes <= 2,
        "el selector y la fuente elegida"
    );
}

/// Un ciclo que solo existe con el selector activado también se corta.
#[test]
fn un_ciclo_dinamico_se_corta() {
    let banco = Banco::nuevo();
    let (ciclo, semilla) = (banco.senal(false), banco.senal(1));
    let otro: Arc<OnceLock<Computed<i32>>> = Arc::default();
    let a = {
        let (ciclo, semilla, otro) = (ciclo.clone(), semilla.clone(), Arc::clone(&otro));
        Computed::new(move || {
            semilla.get()
                + match otro.get() {
                    Some(b) if ciclo.get() => b.get(),
                    _ => 0,
                }
        })
    };
    let b = {
        let a = a.clone();
        Computed::new(move || a.get() + 1)
    };
    assert!(otro.set(b.clone()).is_ok());
    semilla.set(2);
    banco.drenar();
    let sano = b.get();
    ciclo.set(true);
    let drenajes = banco.drenar();
    assert_eq!(sano, 3);
    assert!(drenajes > 10, "el ciclo llegó a girar: {drenajes}");
    ciclo.set(false);
    banco.drenar();
    assert_eq!((a.get(), b.get()), (2, 3), "se recupera al salir del ciclo");
}

/// Una evaluación que cambia lo que acaba de leer, con una señal nueva cada vez, no
/// gira para siempre.
#[test]
fn una_evaluacion_que_invalida_lo_que_lee_termina() {
    let banco = Banco::nuevo();
    let base = banco.senal(0);
    let evaluaciones = Arc::new(AtomicUsize::new(0));
    let hub = Arc::clone(&banco.hub);
    let valor = {
        let (base, evaluaciones) = (base.clone(), Arc::clone(&evaluaciones));
        Computed::new(move || {
            evaluaciones.fetch_add(1, Ordering::SeqCst);
            let propia = Signal::new_in(0, Arc::clone(&hub));
            let v = base.get() + propia.get();
            propia.set(1);
            v
        })
    };
    banco.drenar();
    base.set(5);
    banco.drenar();
    assert_eq!(valor.get(), 5);
    assert!(evaluaciones.load(Ordering::SeqCst) <= 2 * (HOP_LIMIT as usize + 2));
}

/// Una fuente de otro hub que cambia y entrega su aviso durante CADA evaluación pide
/// siempre otra más: también se corta en `HOP_LIMIT`.
#[test]
fn una_fuente_que_cambia_en_cada_evaluacion_se_corta() {
    let (banco, ajeno) = (Banco::nuevo(), Banco::nuevo());
    let base = banco.senal(0);
    let evaluaciones = Arc::new(AtomicUsize::new(0));
    let valor = {
        let (base, evaluaciones) = (base.clone(), Arc::clone(&evaluaciones));
        let hub = Arc::clone(&ajeno.hub);
        Computed::new(move || {
            evaluaciones.fetch_add(1, Ordering::SeqCst);
            let propia = Signal::new_in(0, Arc::clone(&hub));
            let v = base.get() + propia.get();
            thread::scope(|s| {
                s.spawn(|| {
                    propia.set(1);
                    let _ = StateRuntime::with_hub(Arc::clone(&hub)).drain();
                });
            });
            v
        })
    };
    banco.drenar();
    let al_construir = evaluaciones.load(Ordering::SeqCst);
    base.set(5);
    banco.drenar();
    assert_eq!(valor.get(), 5);
    let limite = HOP_LIMIT as usize + 2;
    assert!((2..=limite).contains(&al_construir), "{al_construir}");
    assert!(evaluaciones.load(Ordering::SeqCst) - al_construir <= limite);
}

/// `Computed::new` está permitido dentro de un reductor, donde escribir una señal
/// paniquea. Si una fuente cambia en medio, la reevaluación se pide igual.
#[test]
fn se_construye_dentro_de_un_reductor_y_la_fuente_cambia_en_medio() {
    let banco = Banco::nuevo();
    let (contenedor, b) = (banco.senal(0), banco.senal(10));
    let (tras_leer, creado) = (Compuerta::nueva(), Arc::new(OnceLock::new()));
    let detenido = tras_leer.armar();
    thread::scope(|s| {
        s.spawn(|| {
            contenedor.update(|n| {
                let (b, tras_leer) = (b.clone(), tras_leer.clone());
                let _ = creado.set(Computed::new(move || {
                    let v = b.get();
                    tras_leer.cruzar();
                    v
                }));
                *n += 1;
            });
        });
        detenido.esperar();
        b.set(11);
        banco.drenar();
        detenido.soltar();
    });
    banco.drenar();
    assert_eq!((contenedor.get(), creado.get().unwrap().get()), (1, 11));
}

/// Un efecto sigue a la fuente nueva desde su primer cambio, una vez por cambio.
#[test]
fn un_efecto_sigue_a_la_fuente_nueva() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let vistos: Arc<Mutex<Vec<i32>>> = Arc::default();
    let efecto = {
        let (usar_b, b, vistos) = (usar_b.clone(), b.clone(), Arc::clone(&vistos));
        Effect::new(move || {
            let v = if usar_b.get() { b.get() } else { a.get() };
            tomar(&vistos).push(v);
        })
    };
    usar_b.set(true);
    banco.drenar();
    b.set(11);
    banco.drenar();
    assert_eq!(*tomar(&vistos), [1, 10, 11]);
    efecto.dispose();
    b.set(12);
    banco.drenar();
    assert_eq!(tomar(&vistos).len(), 3);
}

// --------------------------------------------------- 5. Destrucción y memoria

/// Mil computed creados, movidos de fuente y soltados: no queda nada de ellos.
#[test]
fn mil_ciclos_de_creacion_y_destruccion_no_retienen_nada() {
    let banco = Banco::nuevo();
    let (usar_b, a, b) = (banco.senal(false), banco.senal(1), banco.senal(10));
    let receptores = |banco: &Banco| tomar(&banco.hub.delivery).len();
    let iniciales = receptores(&banco);
    let mut capturas: Vec<Weak<()>> = Vec::new();
    for n in 0..1000 {
        let captura = Arc::new(());
        capturas.push(Arc::downgrade(&captura));
        let (usar_b_c, a_c, b_c) = (usar_b.clone(), a.clone(), b.clone());
        let valor = Computed::new(move || {
            let _ = &captura;
            if usar_b_c.get() { b_c.get() } else { a_c.get() }
        });
        usar_b.set(n % 2 == 0);
        banco.drenar();
        b.set(n + 100);
        a.set(-n);
        banco.drenar();
        let esperado = if n % 2 == 0 { n + 100 } else { -n };
        assert_eq!(valor.get(), esperado, "ciclo {n}");
        if n % 3 == 0 {
            valor.dispose();
            valor.dispose();
        }
    }
    assert!(capturas.iter().all(|c| c.upgrade().is_none()));
    assert_eq!(
        (
            usar_b.subscriber_count(),
            a.subscriber_count(),
            b.subscriber_count()
        ),
        (0, 0, 0)
    );
    assert_eq!(receptores(&banco), iniciales, "receptores del hub");
}

/// Los que pidieron una reevaluación propia tampoco dejan nada en el hub.
#[test]
fn el_aviso_propio_se_libera_con_el_computed() {
    for desechar in [false, true] {
        let c = Carrera::nueva();
        c.pasar_a_b(|| {
            c.b.set(11);
            c.banco.drenar();
        });
        c.banco.drenar();
        assert_eq!(c.valor.get(), 11);
        let Carrera {
            banco, a, b, valor, ..
        } = c;
        if desechar {
            // Quedan las dos fuentes y la salida congelada.
            valor.dispose();
            assert_eq!(tomar(&banco.hub.delivery).len(), 3);
        }
        drop(valor);
        assert_eq!(tomar(&banco.hub.delivery).len(), 2);
        assert_eq!((a.subscriber_count(), b.subscriber_count()), (0, 0));
    }
}

/// Un computed desechado con su reevaluación pendiente no revive.
#[test]
fn desechar_con_la_reevaluacion_pendiente_no_revive() {
    let c = Carrera::nueva();
    c.pasar_a_b(|| {
        c.b.set(11);
        c.banco.drenar();
    });
    let antes = c.valor.get();
    c.valor.dispose();
    c.banco.drenar();
    assert_eq!(c.valor.get(), antes);
}

/// Si la fuente muere, el computed conserva el valor y cambia de fuente igual.
#[test]
fn la_fuente_muere_y_el_computed_sigue_con_otra() {
    let banco = Banco::nuevo();
    let (usar_b, b) = (banco.senal(false), banco.senal(10));
    let a: Arc<Mutex<Option<Signal<i32>>>> = Arc::new(Mutex::new(Some(banco.senal(1))));
    let debil = tomar(&a).as_ref().unwrap().downgrade();
    let valor = {
        let (usar_b, a, b) = (usar_b.clone(), Arc::clone(&a), b.clone());
        Computed::new(move || {
            if usar_b.get() {
                return b.get();
            }
            let a = tomar(&a).clone();
            a.map_or(-1, |a| a.get())
        })
    };
    *tomar(&a) = None;
    assert!(
        debil.upgrade().is_none(),
        "el computed no retiene la fuente"
    );
    banco.drenar();
    let conservado = valor.get();
    usar_b.set(true);
    banco.drenar();
    b.set(11);
    banco.drenar();
    assert_eq!((conservado, valor.get()), (1, 11));
}

/// Una fuente retirada se libera aunque no haya más actividad.
#[test]
fn una_fuente_retirada_se_libera_sin_mas_actividad() {
    let banco = Banco::nuevo();
    let usar_b = banco.senal(false);
    let testigo = Arc::new(());
    #[derive(Clone)]
    struct ConTestigo(#[allow(dead_code)] Arc<()>);
    impl PartialEq for ConTestigo {
        fn eq(&self, _: &Self) -> bool {
            false
        }
    }
    let a = Arc::new(Mutex::new(Some(
        banco.senal(ConTestigo(Arc::clone(&testigo))),
    )));
    let valor = {
        let (usar_b, a) = (usar_b.clone(), Arc::clone(&a));
        Computed::new(move || {
            if usar_b.get() {
                return 0;
            }
            let a = tomar(&a).clone();
            a.map_or(1, |a| a.with(|_| 1))
        })
    };
    usar_b.set(true);
    banco.drenar();
    *tomar(&a) = None;
    assert_eq!(Arc::strong_count(&testigo), 1);
    assert_eq!(valor.get(), 0);
}
