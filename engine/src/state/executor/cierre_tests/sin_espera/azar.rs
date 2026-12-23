//! Secuencias al azar, reproducibles por semilla: cuatro recursos, sus clones y señales,
//! escritores y respuestas que no terminan hasta que se los suelta, vencimientos, cierres
//! de sesión y cambios de cuenta.
//!
//! Cada valor lleva la generación del recurso para la que se creó. Tras cada operación se
//! exige que todo lo visible sea de la generación vigente y que no provenga de una carga
//! que ya se había interrumpido.
//!
//! `NUI_SEMILLA=n` corre solo esa semilla.

use std::collections::HashSet;

use super::*;
use crate::state::resource::ManualFlight;

const SEMILLAS: u64 = 24;
const PASOS: usize = 5_000;
const RECURSOS: usize = 4;
const HORA: Duration = Duration::from_secs(3600);

/// Dato de una cuenta, con la generación del recurso y una identidad.
struct Ficha {
    generacion: u64,
    id: u64,
    vivas: Arc<AtomicUsize>,
}

impl Ficha {
    fn nueva(generacion: u64, id: u64, vivas: &Arc<AtomicUsize>) -> Self {
        vivas.fetch_add(1, SeqCst);
        Self {
            generacion,
            id,
            vivas: Arc::clone(vivas),
        }
    }
}

impl Clone for Ficha {
    fn clone(&self) -> Self {
        Self::nueva(self.generacion, self.id, &self.vivas)
    }
}

impl PartialEq for Ficha {
    fn eq(&self, otra: &Self) -> bool {
        (self.generacion, self.id) == (otra.generacion, otra.id)
    }
}

impl Drop for Ficha {
    fn drop(&mut self) {
        assert_ne!(self.vivas.fetch_sub(1, SeqCst), 0, "destruida dos veces");
    }
}

type R = Resource<Ficha, String>;
type Senal = Signal<Estado<Ficha>>;

struct Carga {
    recurso: usize,
    id: u64,
    tarea: TaskHandle,
    abrir: Option<Sender<()>>,
}

struct Celda {
    duenos: Vec<R>,
    senal: Senal,
    generacion: u64,
    /// Escritor vigente, con el valor que va a publicar. Un reset lo pasa a `restos`.
    escritor: Option<(Escritura, u64)>,
    vuelo: Option<(ManualFlight<Ficha, String>, u64)>,
    visto: Arc<Mutex<Option<Estado<u64>>>>,
    _sub: crate::state::Subscription,
}

struct Mundo {
    banco: Banco,
    azar: u64,
    ids: u64,
    vivas: Arc<AtomicUsize>,
    celdas: Vec<Celda>,
    cargas: Vec<Carga>,
    /// Escrituras de una generación anterior: no se pueden aplicar.
    restos: Vec<Escritura>,
    /// Identidad de lo que no puede aparecer nunca más.
    prohibidas: HashSet<u64>,
    senales: Vec<(Senal, u64)>,
}

fn sin_dato(estado: &Estado<Ficha>) -> Estado<u64> {
    match estado {
        ResourceState::Idle => ResourceState::Idle,
        ResourceState::Loading => ResourceState::Loading,
        ResourceState::Ready(f) => ResourceState::Ready(f.id),
        ResourceState::Failed(e) => ResourceState::Failed(e.clone()),
    }
}

impl Celda {
    fn nueva(hub: &Arc<ReactiveHub>) -> Self {
        let r = R::new_in(Arc::clone(hub));
        let visto = Arc::new(Mutex::new(None));
        let sub = {
            let visto = Arc::clone(&visto);
            r.state()
                .subscribe(move |e| *visto.lock().unwrap() = Some(sin_dato(e)))
        };
        Self {
            senal: r.state().clone(),
            duenos: vec![r],
            generacion: 0,
            escritor: None,
            vuelo: None,
            visto,
            _sub: sub,
        }
    }
}

impl Mundo {
    fn nuevo(semilla: u64) -> Self {
        let banco = Banco::crear(4, 64);
        banco.executor.timer().set_manual();
        let celdas = (0..RECURSOS).map(|_| Celda::nueva(&banco.hub)).collect();
        Self {
            banco,
            azar: semilla.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            ids: 0,
            vivas: Arc::new(AtomicUsize::new(0)),
            celdas,
            cargas: Vec::new(),
            restos: Vec::new(),
            prohibidas: HashSet::new(),
            senales: Vec::new(),
        }
    }

    fn hasta_n(&mut self, n: usize) -> usize {
        self.azar ^= self.azar << 13;
        self.azar ^= self.azar >> 7;
        self.azar ^= self.azar << 17;
        usize::try_from(self.azar >> 33).unwrap() % n
    }

    fn ficha(&mut self, i: usize) -> Ficha {
        self.ids += 1;
        Ficha::nueva(self.celdas[i].generacion, self.ids, &self.vivas)
    }

    /// Las cargas del recurso que siguen trabadas no pueden publicar desde ahora.
    fn prohibir(&mut self, i: usize) {
        for carga in &self.cargas {
            if carga.recurso == i && carga.abrir.is_some() {
                self.prohibidas.insert(carga.id);
            }
        }
        if let Some((_, id)) = &self.celdas[i].vuelo {
            self.prohibidas.insert(*id);
        }
    }

    fn libre(&self, i: usize) -> bool {
        self.celdas[i].escritor.is_none()
    }

    fn cargar(&mut self, i: usize, trabada: bool) {
        // Las trabadas dejan siempre un worker libre.
        let trabadas = self.cargas.iter().filter(|c| c.abrir.is_some()).count();
        if !self.libre(i) || (trabada && trabadas >= 3) {
            return;
        }
        let ficha = self.ficha(i);
        let id = ficha.id;
        let (abrir, orden) = mpsc::channel::<()>();
        let opciones = TaskOptions {
            deadline: Some(HORA),
        };
        let r = &self.celdas[i].duenos[0];
        let admision = r.load_cancellable_in(&self.banco.session, opciones, move |_| {
            let _ = orden.recv_timeout(TOPE * 3);
            Ok(ficha)
        });
        if let Admission::Accepted(tarea) | Admission::Replaced(tarea) = admision {
            // La activa todavía puede publicar: la nueva corre después de ella.
            if let Some((_, id)) = &self.celdas[i].vuelo {
                self.prohibidas.insert(*id);
            }
            self.cargas.push(Carga {
                recurso: i,
                id,
                tarea,
                abrir: trabada.then_some(abrir),
            });
        }
    }

    fn reset(&mut self, i: usize) {
        self.prohibir(i);
        let celda = &mut self.celdas[i];
        celda.duenos[0].reset();
        celda.generacion += 1;
        let (senal, generacion) = (celda.senal.clone(), celda.generacion);
        if let Some((escritura, id)) = celda.escritor.take() {
            self.prohibidas.insert(id);
            self.restos.push(escritura);
        }
        assert!(
            matches!(senal.get(), ResourceState::Idle),
            "generación {generacion}"
        );
    }

    /// Suelta un dueño; si era el último, estrena recurso y conserva la señal un tiempo.
    fn soltar(&mut self, i: usize) {
        if self.celdas[i].duenos.len() == 1 {
            self.prohibir(i);
            let nueva = Celda::nueva(&self.banco.hub);
            let vieja = std::mem::replace(&mut self.celdas[i], nueva);
            // Las cargas de la anterior ya no son de esta posición.
            for carga in &mut self.cargas {
                if carga.recurso == i {
                    carga.recurso = usize::MAX;
                }
            }
            self.senales.push((vieja.senal.clone(), vieja.generacion));
            drop(vieja.duenos);
            if let Some((vuelo, id)) = vieja.vuelo {
                assert!(self.prohibidas.contains(&id));
                let f = Ficha::nueva(vieja.generacion, id, &self.vivas);
                if vieja.escritor.is_none() {
                    assert!(!vuelo.resolve(f), "publicó sin dueño");
                }
            }
            // La escritura es de quien tiene la señal: vale.
            if let Some((escritura, _)) = vieja.escritor {
                escritura.terminar();
            }
            if self.senales.len() > 6 {
                self.senales.remove(0);
            }
        } else {
            self.celdas[i].duenos.pop();
        }
    }

    fn cerrar_sesion(&mut self) {
        let informe = self.banco.session.close(CERO);
        for i in 0..RECURSOS {
            // Los vuelos manuales no son de la sesión.
            let trabadas: Vec<_> = self
                .cargas
                .iter()
                .filter(|c| c.recurso == i && c.abrir.is_some())
                .map(|c| c.id)
                .collect();
            self.prohibidas.extend(trabadas);
        }
        assert!(informe.still_running <= self.cargas.len());
        self.banco.session = self.banco.executor.open_session();
    }

    fn vencer(&mut self) {
        // El reloj simulado espera a que se suelte lo retenido.
        if self.celdas.iter().any(|c| c.escritor.is_some()) {
            return;
        }
        for i in 0..RECURSOS {
            let trabadas: Vec<_> = self
                .cargas
                .iter()
                .filter(|c| c.recurso == i && c.abrir.is_some())
                .map(|c| c.id)
                .collect();
            self.prohibidas.extend(trabadas);
        }
        self.banco
            .executor
            .timer()
            .tick(Instant::now() + HORA * 2, |_| ());
    }

    fn paso(&mut self) {
        let i = self.hasta_n(RECURSOS);
        match self.hasta_n(100) {
            0..=15 => self.cargar(i, false),
            16..=27 => self.cargar(i, true),
            28..=39 => self.reset(i),
            40..=44 if self.libre(i) => {
                self.prohibir(i);
                self.celdas[i].duenos[0].cancel();
            }
            45..=50 => self.soltar(i),
            51..=56 if self.celdas[i].duenos.len() < 4 => {
                let otro = self.celdas[i].duenos[0].clone();
                self.celdas[i].duenos.push(otro);
            }
            57..=59 => self.vencer(),
            60..=64 if self.libre(i) => {
                if let Some(vuelo) = self.celdas[i].duenos[0].start_flight() {
                    self.ids += 1;
                    self.celdas[i].vuelo = Some((vuelo, self.ids));
                }
            }
            65..=69 if self.libre(i) => {
                if let Some((vuelo, id)) = self.celdas[i].vuelo.take() {
                    let f = Ficha::nueva(self.celdas[i].generacion, id, &self.vivas);
                    let aplico = vuelo.resolve(f);
                    assert!(!(aplico && self.prohibidas.contains(&id)));
                }
            }
            70..=71 if self.libre(i) => {
                let error = format!("g{}", self.celdas[i].generacion);
                let _ = self.celdas[i].duenos[0].fail(error);
            }
            72..=73 => self.cerrar_sesion(),
            74..=81 => {
                // Una respuesta tardía.
                if !self.cargas.is_empty() {
                    let n = self.hasta_n(self.cargas.len());
                    self.cargas[n].abrir = None;
                }
            }
            82..=83 => (0..RECURSOS).for_each(|i| self.reset(i)),
            84..=88 if self.libre(i) && self.restos.len() < 6 => {
                let ficha = self.ficha(i);
                let id = ficha.id;
                let escritura = Escritura::de(&self.celdas[i].senal, ResourceState::Ready(ficha));
                self.celdas[i].escritor = Some((escritura, id));
            }
            89..=92 => {
                if let Some((escritura, _)) = self.celdas[i].escritor.take() {
                    assert!(escritura.terminar(), "era la vigente");
                } else if let Some(resto) = self.restos.pop() {
                    assert!(!resto.terminar(), "es de otra generación");
                }
            }
            93..=95 => {
                if !self.cargas.is_empty() {
                    let n = self.hasta_n(self.cargas.len());
                    let trabada = self.cargas[n].abrir.is_some();
                    let _ = self.cargas[n].tarea.cancel_scope_dismounted();
                    if trabada {
                        let id = self.cargas[n].id;
                        self.prohibidas.insert(id);
                    }
                }
            }
            96..=99 => {
                self.banco.runtime.drain();
            }
            _ => {}
        }
        self.cargas
            .retain(|c| c.abrir.is_some() || !c.tarea.is_finished());
    }

    #[track_caller]
    fn revisar(&self, semilla: u64, paso: usize) {
        let vigentes = self.celdas.iter().map(|c| (&c.senal, c.generacion));
        let anteriores = self.senales.iter().map(|(s, g)| (s, *g));
        for (senal, generacion) in vigentes.chain(anteriores) {
            match senal.get() {
                ResourceState::Ready(f) => {
                    assert_eq!(f.generacion, generacion, "semilla {semilla}, paso {paso}");
                    assert!(
                        !self.prohibidas.contains(&f.id),
                        "semilla {semilla}, paso {paso}: {} se había interrumpido",
                        f.id
                    );
                }
                ResourceState::Failed(e) => {
                    assert_eq!(
                        e,
                        format!("g{generacion}"),
                        "semilla {semilla}, paso {paso}"
                    );
                }
                _ => {}
            }
        }
    }

    /// Suelta todo lo retenido: los contadores vuelven a cero y nadie perdió un aviso.
    fn terminar(mut self, semilla: u64) {
        for resto in self.restos.drain(..) {
            assert!(!resto.terminar(), "semilla {semilla}");
        }
        for celda in &mut self.celdas {
            if let Some((escritura, _)) = celda.escritor.take() {
                assert!(escritura.terminar(), "semilla {semilla}");
            }
            celda.vuelo = None;
        }
        for carga in &mut self.cargas {
            carga.abrir = None;
        }
        for carga in &self.cargas {
            hasta("terminan las cargas", || carga.tarea.is_finished());
        }
        self.revisar(semilla, PASOS);
        self.banco.drenar();
        for celda in &self.celdas {
            if let Some(visto) = &*celda.visto.lock().unwrap() {
                assert_eq!(*visto, sin_dato(&celda.senal.get()), "semilla {semilla}");
            }
        }
        self.banco.exigir_vacio();
        let nucleos: Vec<_> = self
            .celdas
            .iter()
            .flat_map(|c| c.duenos.first().map(nucleo))
            .collect();
        self.cargas.clear();
        self.celdas.clear();
        self.senales.clear();
        nucleos.iter().for_each(sin_nucleo);
        self.banco.drenar();
        hasta("no queda ningún dato", || self.vivas.load(SeqCst) == 0);
    }
}

fn correr(semillas: impl Iterator<Item = u64>) {
    let pedida = std::env::var("NUI_SEMILLA")
        .ok()
        .and_then(|s| s.parse().ok());
    for semilla in semillas {
        if pedida.is_some_and(|p: u64| p != semilla) {
            continue;
        }
        let mut mundo = Mundo::nuevo(semilla);
        // Las semillas pares corren como el hilo de interfaz de una app.
        let ui = (semilla % 2 == 0).then(act_as_ui_thread);
        for paso in 0..PASOS {
            mundo.paso();
            mundo.revisar(semilla, paso);
        }
        mundo.terminar(semilla);
        drop(ui);
        eprintln!("SEMILLA\t{semilla}\t{PASOS}");
    }
}

#[test]
fn a01_secuencias_al_azar_primera_parte() {
    correr(1..=SEMILLAS / 2);
}

#[test]
fn a02_secuencias_al_azar_segunda_parte() {
    correr(SEMILLAS / 2 + 1..=SEMILLAS);
}
