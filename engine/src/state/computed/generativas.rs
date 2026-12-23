//! 014-B2.2 — secuencias pseudoaleatorias reproducibles contra un cálculo directo.
//!
//! Cada fallo informa la semilla y el paso. Para repetir una:
//! `NUI_SEMILLA=<n> cargo test -p engine --lib computed::generativas`.
//! `NUI_OPERACIONES` cambia la longitud.

use std::sync::Weak;
use std::sync::atomic::AtomicUsize;

use super::dinamicas::{Banco, tomar};
use super::*;
use crate::state::resource::{Resource, ResourceState};
use crate::state::subscriber::Subscription;

/// xorshift64*: suficiente para mezclar operaciones, sin dependencias nuevas.
struct Azar(u64);

impl Azar {
    fn nuevo(semilla: u64) -> Self {
        Self(semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn siguiente(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn hasta(&mut self, n: usize) -> usize {
        (self.siguiente() >> 33) as usize % n
    }
}

const FUENTES: usize = 6;
const RECURSOS: usize = 3;

/// Todo lo que se puede leer.
#[derive(Clone)]
struct Estado {
    selector: Signal<usize>,
    filtro: Signal<Vec<usize>>,
    fuentes: Vec<Signal<i64>>,
    recursos: Vec<Resource<i64, i64>>,
}

/// Qué calcula un computed. Los índices salen del azar, así que el grafo cambia.
#[derive(Clone, Copy)]
enum Forma {
    /// Una fuente según el selector.
    Elegida(usize),
    /// La suma de las fuentes del filtro.
    Suma,
    /// El recurso que indica el selector.
    Recurso(usize),
    /// Otro computed o una fuente, según el selector.
    SobreOtro(usize),
}

impl Forma {
    /// El cálculo, con `anterior` como valor del computed del que depende.
    fn calcular(self, e: &Estado, anterior: impl Fn() -> i64) -> i64 {
        let s = e.selector.get();
        match self {
            Self::Elegida(k) => e.fuentes[(s + k) % FUENTES].get(),
            Self::Suma => e.filtro.get().iter().map(|i| e.fuentes[*i].get()).sum(),
            Self::Recurso(k) => match e.recursos[(s + k) % RECURSOS].snapshot() {
                ResourceState::Idle => -1,
                ResourceState::Loading => -2,
                ResourceState::Ready(v) => v,
                ResourceState::Failed(v) => -v,
            },
            Self::SobreOtro(k) if (s + k).is_multiple_of(2) => anterior() + 1,
            Self::SobreOtro(k) => e.fuentes[k % FUENTES].get(),
        }
    }
}

struct Nodo {
    forma: Forma,
    /// Se crea después de su base y muere antes: el grafo no tiene ciclos.
    base: Option<usize>,
    valor: Computed<i64>,
    visto: Arc<Mutex<Option<i64>>>,
    suscripcion: Option<Subscription>,
    captura: Weak<()>,
}

struct Mundo {
    banco: Banco,
    e: Estado,
    nodos: Vec<Nodo>,
    evaluaciones: Arc<AtomicUsize>,
    capturas: Vec<Weak<()>>,
}

impl Mundo {
    fn nuevo() -> Self {
        let banco = Banco::nuevo();
        let e = Estado {
            selector: banco.senal(0),
            filtro: banco.senal(vec![0]),
            fuentes: (0..FUENTES as i64).map(|i| banco.senal(i)).collect(),
            recursos: (0..RECURSOS)
                .map(|_| Resource::new_in(Arc::clone(&banco.hub)))
                .collect(),
        };
        Self {
            banco,
            e,
            nodos: Vec::new(),
            evaluaciones: Arc::default(),
            capturas: Vec::new(),
        }
    }

    fn crear(&mut self, azar: &mut Azar) {
        let k = azar.hasta(FUENTES);
        let base = (!self.nodos.is_empty()).then(|| azar.hasta(self.nodos.len()));
        let forma = match (azar.hasta(4), base) {
            (0, _) => Forma::Suma,
            (1, _) => Forma::Recurso(k),
            (2, Some(_)) => Forma::SobreOtro(k),
            _ => Forma::Elegida(k),
        };
        let captura = Arc::new(());
        let debil = Arc::downgrade(&captura);
        let valor = {
            let (e, evaluaciones) = (self.e.clone(), Arc::clone(&self.evaluaciones));
            let anterior = base.map(|i| self.nodos[i].valor.clone());
            Computed::new(move || {
                let _ = &captura;
                evaluaciones.fetch_add(1, Ordering::SeqCst);
                forma.calcular(&e, || anterior.as_ref().expect("base").get())
            })
        };
        self.nodos.push(Nodo {
            forma,
            base,
            valor,
            visto: Arc::default(),
            suscripcion: None,
            captura: debil,
        });
    }

    /// Suelta el último: nadie depende de él.
    fn destruir(&mut self, desechar_antes: bool) {
        if let Some(nodo) = self.nodos.pop() {
            if desechar_antes {
                nodo.valor.dispose();
            }
            self.capturas.push(nodo.captura.clone());
        }
    }

    fn suscribir(&mut self, i: usize) {
        let nodo = &mut self.nodos[i];
        let visto = Arc::clone(&nodo.visto);
        *tomar(&visto) = Some(nodo.valor.get());
        nodo.suscripcion = Some(nodo.valor.subscribe(move |v| *tomar(&visto) = Some(*v)));
    }

    /// Una operación al azar que no drena.
    fn operar(&mut self, azar: &mut Azar) {
        let v = azar.hasta(50) as i64;
        match azar.hasta(16) {
            0..=2 => {
                self.e.selector.set(azar.hasta(12));
            }
            3..=6 => {
                self.e.fuentes[azar.hasta(FUENTES)].set(v);
            }
            7 => {
                let n = azar.hasta(4);
                let filtro = (0..n).map(|_| azar.hasta(FUENTES)).collect();
                self.e.filtro.set(filtro);
            }
            8 | 9 => {
                let r = &self.e.recursos[azar.hasta(RECURSOS)];
                match azar.hasta(4) {
                    0 => drop(r.start()),
                    1 => drop(r.start() && r.resolve(v)),
                    2 => drop(r.start() && r.fail(v)),
                    _ => drop(r.reset()),
                }
            }
            10 if self.nodos.len() < 12 => self.crear(azar),
            11 => self.destruir(v % 2 == 0),
            12 if !self.nodos.is_empty() => {
                let i = azar.hasta(self.nodos.len());
                self.suscribir(i);
            }
            13 if !self.nodos.is_empty() => {
                let i = azar.hasta(self.nodos.len());
                self.nodos[i].suscripcion = None;
            }
            14 if !self.nodos.is_empty() => {
                let i = azar.hasta(self.nodos.len());
                let _ = self.nodos[i].valor.refresh();
            }
            15 if !self.nodos.is_empty() => {
                let i = azar.hasta(self.nodos.len());
                let _ = self.nodos[i].valor.get();
            }
            _ => {}
        }
    }

    /// Drena hasta el reposo y compara cada valor con el cálculo directo. Los
    /// diagnósticos se consultan después.
    fn comprobar(&self, donde: &str) {
        self.banco.drenar();
        let observados: Vec<i64> = self.nodos.iter().map(|n| n.valor.get()).collect();
        let mut directos: Vec<i64> = Vec::new();
        for nodo in &self.nodos {
            let directo = nodo
                .forma
                .calcular(&self.e, || directos[nodo.base.expect("base")]);
            directos.push(directo);
        }
        assert_eq!(observados, directos, "{donde}");
        for (i, nodo) in self.nodos.iter().enumerate() {
            if nodo.suscripcion.is_some() {
                assert_eq!(*tomar(&nodo.visto), Some(directos[i]), "{donde}, nodo {i}");
            }
        }
        // En reposo: nada pendiente y nadie se despierta solo.
        let evaluaciones = self.evaluaciones.load(Ordering::SeqCst);
        assert!(!self.banco.runtime.has_pending() && !self.banco.runtime.drain());
        assert_eq!(self.evaluaciones.load(Ordering::SeqCst), evaluaciones);
        // Las suscripciones a las fuentes son exactamente las dependencias vigentes.
        let en_fuentes: usize = self.e.selector.subscriber_count()
            + self.e.filtro.subscriber_count()
            + self
                .e
                .fuentes
                .iter()
                .map(Signal::subscriber_count)
                .sum::<usize>()
            + self
                .e
                .recursos
                .iter()
                .map(|r| r.state().subscriber_count())
                .sum::<usize>();
        let entre_nodos: usize = self.nodos.iter().map(|n| n.valor.subscriber_count()).sum();
        let externos = self
            .nodos
            .iter()
            .filter(|n| n.suscripcion.is_some())
            .count();
        let dependencias: usize = self.nodos.iter().map(|n| n.valor.dependency_count()).sum();
        assert_eq!(en_fuentes + entre_nodos - externos, dependencias, "{donde}");
        assert!(
            self.capturas.iter().all(|c| c.upgrade().is_none()),
            "{donde}: un computed soltado sigue vivo"
        );
    }
}

fn variable(nombre: &str) -> Option<u64> {
    std::env::var(nombre).ok()?.parse().ok()
}

fn semillas(por_defecto: std::ops::Range<u64>) -> Vec<u64> {
    variable("NUI_SEMILLA").map_or_else(|| por_defecto.collect(), |s| vec![s])
}

/// Veinte semillas de 1000 operaciones, en un hilo.
#[test]
fn veinte_mil_operaciones_coinciden_con_el_calculo_directo() {
    let operaciones = variable("NUI_OPERACIONES").unwrap_or(1000);
    for semilla in semillas(1..21) {
        let mut azar = Azar::nuevo(semilla);
        let mut mundo = Mundo::nuevo();
        for paso in 0..operaciones {
            mundo.operar(&mut azar);
            // A veces se drena un solo salto; a veces hasta el reposo.
            match azar.hasta(6) {
                0 | 1 => drop(mundo.banco.runtime.drain()),
                2 => mundo.comprobar(&format!("semilla {semilla}, paso {paso}")),
                _ => {}
            }
        }
        mundo.comprobar(&format!("semilla {semilla}, final"));
        while !mundo.nodos.is_empty() {
            mundo.destruir(false);
        }
        mundo.comprobar(&format!("semilla {semilla}, sin computed"));
    }
}

/// Las mismas operaciones con otro hilo que escribe y refresca a la vez. El orden no se
/// repite, pero al llegar al reposo el resultado tiene que coincidir igual.
#[test]
fn con_actividad_simultanea_tambien_coinciden() {
    let operaciones = variable("NUI_OPERACIONES").unwrap_or(1000);
    for semilla in semillas(101..111) {
        let mut azar = Azar::nuevo(semilla);
        let mut mundo = Mundo::nuevo();
        for _ in 0..6 {
            mundo.crear(&mut azar);
        }
        for tramo in 0..operaciones / 50 {
            let (e, valores) = (
                mundo.e.clone(),
                mundo
                    .nodos
                    .iter()
                    .map(|n| n.valor.clone())
                    .collect::<Vec<_>>(),
            );
            let mut ajeno = Azar::nuevo(semilla * 1000 + tramo);
            std::thread::scope(|s| {
                s.spawn(move || {
                    for _ in 0..50 {
                        let v = ajeno.hasta(50) as i64;
                        match ajeno.hasta(4) {
                            0 => drop(e.selector.set(ajeno.hasta(12))),
                            1 => drop(valores[ajeno.hasta(valores.len())].refresh()),
                            _ => drop(e.fuentes[ajeno.hasta(FUENTES)].set(v)),
                        }
                    }
                });
                for _ in 0..50 {
                    let v = azar.hasta(50) as i64;
                    match azar.hasta(5) {
                        0 => drop(mundo.e.selector.set(azar.hasta(12))),
                        1 => drop(mundo.e.fuentes[azar.hasta(FUENTES)].set(v)),
                        2 => drop(mundo.e.recursos[azar.hasta(RECURSOS)].reset()),
                        _ => drop(mundo.banco.runtime.drain()),
                    }
                }
            });
            mundo.comprobar(&format!("semilla {semilla}, tramo {tramo}"));
        }
    }
}
