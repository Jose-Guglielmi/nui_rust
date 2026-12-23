//! DevTools: historial de cambios reactivos (spec §8, Fase 7).
//!
//! Un [`DevTools`] es un inspector que se instala EN el [`ReactiveHub`]
//! compartido y registra **CADA cambio efectivo de CUALQUIER señal** de ese
//! hub en un historial consultable. Es el embudo único de diagnóstico del
//! núcleo reactivo: no necesita tocar `Signal`, `Store` ni `Computed`
//! individualmente — el hook vive en el encolado del hub
//! (`ReactiveHub::enqueue` + `after_enqueue`), por donde pasa
//! obligatoriamente todo cambio real (los `set` que no cambian el valor se
//! descartan por igualdad ANTES del push, así que no registran).
//!
//! # Qué registra y qué no
//!
//! * Registra el **cambio**, no la entrega: el hook se dispara en cada
//!   `push`, incluidos los que la cola del hub deduplicará después. Por eso
//!   el historial es inmediato (visible en el mismo hilo que hizo el `set`,
//!   sin necesidad de drenar el runtime).
//! * Cada entrada ([`DevEvent`]) guarda el token de la señal, su **nombre
//!   opcional** (si la señal se registró con [`Signal::set_name`]) y un
//!   número de orden `seq` **monótono por DevTools** (arranca en 1 y nunca
//!   se reinicia: `clear` vacía el historial pero el contador sigue
//!   creciendo, de modo que los `seq` identifican cambios sin ambigüedad).
//! * **v1 sin valores**: la entrada NO incluye el valor nuevo ni el viejo.
//!   Capturarlos exigiría type-erasure por señal (`T: Any` en el hook, que
//!   hoy solo recibe el `SubToken`) — queda para v2.
//!
//! # Contrato del hook (política de locks)
//!
//! El hub clona el `Arc` del hook dentro de su lock y lo invoca DESPUÉS de
//! soltar el guard: el hook corre **sin ningún lock del hub tomado** y en el
//! **hilo que hizo el `set`** (puede ser un worker, no solo el hilo UI). Por
//! eso el hook es deliberadamente liviano y NO reentrante:
//!
//! * consulta el nombre en el registro global de `signal` ANTES de tomar el
//!   lock del historial (es un lookup de `HashMap`; puede encarecerse si el
//!   registro crece mucho — aceptable en v1);
//! * dentro del lock del historial solo hace `fetch_add` del `seq` + push,
//!   de modo que la asignación de `seq` y la inserción quedan serializadas
//!   por el MISMO mutex y [`DevTools::events`] retorna siempre en orden
//!   estricto de `seq` (dos productores concurrentes no pueden invertirlas);
//! * jamás llama de vuelta al hub ni a `Signal::set`: no hay camino de
//!   re-entrada ni deadlock posible.
//!
//! Igual que el resto del módulo `state`, todos los locks se recuperan del
//! poison con `unwrap_or_else(|poison| poison.into_inner())`: si otro hilo
//! hizo panic sosteniendo el mutex, se prefiere recuperar los datos antes
//! que propagar el pánico al hilo que registraba el cambio.
//!
//! # Ciclo de vida
//!
//! * [`DevTools::attach`] instala el inspector sobre el hub por defecto (el
//!   mismo que usan `Signal::new` y los `Store::new`); [`DevTools::attach_hub`]
//!   (crate) lo instala sobre un hub explícito para aislar en tests.
//! * El hub guarda UN solo slot de inspector: un segundo `attach` sobre el
//!   mismo hub REEMPLAZA al anterior y el DevTools viejo queda **congelado**
//!   (su historial deja de crecer, pero sigue consultable).
//! * [`DevTools::detach`] desinstala el hook (el que esté en el slot, sea o
//!   no suyo). No hay `Drop` que desinstale automáticamente: clonar comparte
//!   el historial y un `Drop` en cualquier clon desinstalaría para todos, así
//!   que el desmontaje es explícito. Si se descarta un `DevTools` sin
//!   `detach`, el hook queda instalado (el hub retiene el closure) y sigue
//!   acumulando en un historial que nadie volverá a leer.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::id::SubToken;
use super::runtime::{InspectorHook, ReactiveHub, default_hub};
use super::signal;

/// Entrada del historial: un cambio efectivo de una señal.
///
/// v1 NO incluye valores (nuevo/viejo): capturarlos exige type-erasure por
/// señal y queda para v2. El `seq` es único dentro de su `DevTools` y
/// creciente sin huecos (incluidos los cambios previos a un `clear`).
#[derive(Debug, Clone, PartialEq)]
pub struct DevEvent {
    /// Token de la señal que cambió.
    pub signal: SubToken,
    /// Nombre registrado con `Signal::set_name`, si existe.
    ///
    /// Se captura AL MOMENTO del registro: los eventos previos a un
    /// `set_name` conservan `None`.
    pub name: Option<String>,
    /// Número de orden del cambio dentro de este DevTools (monótono, desde 1).
    pub seq: u64,
}

/// Inspector de cambios reactivos: historial de TODOS los cambios de las
/// señales del hub donde está instalado.
///
/// Clonar comparte el historial (los campos son `Arc`): un cambio visto por
/// un clon es visible en todos y `clear` desde cualquiera vacía para todos.
/// Para el contrato de hilos y locks, ver las docs del módulo.
#[derive(Clone)]
pub struct DevTools {
    /// Hub inspeccionado: de aquí se lee y desinstala el hook.
    hub: Arc<ReactiveHub>,
    /// Historial compartido entre clones (el hook captura otro `Arc` al
    /// mismo `Mutex`, así que sobrevive aunque el `DevTools` original se
    /// descarte sin `detach`).
    events: Arc<Mutex<Vec<DevEvent>>>,
    /// Contador de orden compartido entre clones. `Relaxed`: el seq no
    /// sincroniza memoria ajena — la exclusión real la da el mutex del
    /// historial, que serializa `fetch_add` + push.
    seq: Arc<AtomicU64>,
}

impl DevTools {
    /// Instala el inspector sobre el hub por defecto del proceso (el mismo
    /// que usan `Signal::new` y los Stores creados con `Store::new`).
    ///
    /// Desde este momento cada cambio efectivo de cualquier señal de ese hub
    /// aterriza en el historial. Ojo: el hub default es compartido, así que
    /// el historial incluirá cambios de señales ajenas a este módulo de
    /// diagnóstico; si el ruido molesta, usar un hub explícito con
    /// [`DevTools::attach_hub`] (crate). Si se descarta el `DevTools` sin
    /// llamar [`DevTools::detach`], el hook queda instalado en el hub.
    #[must_use]
    pub fn attach() -> Self {
        Self::attach_hub(default_hub())
    }

    /// (crate) Instala el inspector sobre un hub explícito (tests /
    /// aislamiento). `pub(crate)` porque `ReactiveHub` es `pub(crate)` y no
    /// puede aparecer en la firma de un método público (E0446).
    ///
    /// Reemplaza cualquier inspector previo del hub: el DevTools anterior
    /// queda congelado (ver docs del módulo).
    #[must_use]
    pub(crate) fn attach_hub(hub: Arc<ReactiveHub>) -> Self {
        let events: Arc<Mutex<Vec<DevEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let seq = Arc::new(AtomicU64::new(0));

        // El closure captura clones de los dos Arc (historial + contador),
        // nunca el DevTools: el hub retiene el hook aunque el handle original
        // se suelte (ver docs del módulo sobre el detach explícito).
        let hook_events = Arc::clone(&events);
        let hook_seq = Arc::clone(&seq);
        let hook: InspectorHook = Arc::new(move |token: SubToken| {
            // Nombre FUERA del lock del historial: el lookup puede encarecerse
            // si el registro global de nombres crece, y así el Mutex crítico
            // queda corto y sin llamadas externas dentro (sin re-entrada).
            let name = signal::registered_name(&token);
            // fetch_add DENTRO del mutex: asignación de seq + push quedan
            // serializados por el mismo lock, así que el Vec queda siempre en
            // orden estricto de seq aunque dos hilos hagan `set` a la vez.
            let mut history = hook_events
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let seq = hook_seq.fetch_add(1, Ordering::Relaxed) + 1;
            history.push(DevEvent {
                signal: token,
                name,
                seq,
            });
        });

        *hub.inspector
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(hook);

        Self { hub, events, seq }
    }

    /// Snapshot del historial COMPLETO en orden de `seq` (clon: el interno
    /// sigue acumulando con los cambios posteriores).
    #[must_use]
    pub fn events(&self) -> Vec<DevEvent> {
        self.events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Cantidad de cambios registrados actualmente en el historial.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// `true` si no hay cambios registrados en el historial.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    }

    /// Vacía el historial.
    ///
    /// El `seq` NO se reinicia: los eventos posteriores siguen el conteo
    /// global de este DevTools, de modo que un `seq` jamás identifica a dos
    /// cambios distintos. `clear` desde un clon vacía el historial de todos
    /// (comparten el mismo `Arc`).
    pub fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }

    /// Desinstala el inspector del hub: los cambios siguientes dejan de
    /// registrarse. El historial propio queda intacto y consultable.
    ///
    /// Quita el hook del ÚNICO slot del hub, sea o no el que este DevTools
    /// instaló (un segundo `attach_hub` lo habría reemplazado). Idempotente
    /// en la práctica: repetirlo deja `None` otra vez.
    pub fn detach(&self) {
        *self
            .hub
            .inspector
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
    }
}

impl fmt::Debug for DevTools {
    /// Debug manual: tamaño del historial y contador `seq` vigente. Nunca
    /// los valores: v1 no los guarda y el contrato de diagnóstico es que el
    /// formateo jamás se bloquea más allá de un lock corto (sin clonar
    /// eventos, solo lee el largo).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.len();
        let seq = self.seq.load(Ordering::Relaxed);
        f.debug_struct("DevTools")
            .field("len", &len)
            .field("seq", &seq)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::signal::Signal;
    use super::*;

    /// Hub aislado propio: los tests corren en paralelo y el hub por defecto
    /// de proceso es compartido, así que cada test (salvo el último, que
    /// ejercita el default explícitamente) usa un hub fresco para no cruzar
    /// historiales. Incluye TODOS los campos del hub, con el slot de
    /// inspector vacío — es el mismo constructor que usan los tests del
    /// resto del módulo `state`.
    fn isolated_hub() -> Arc<ReactiveHub> {
        Arc::new(ReactiveHub::new())
    }

    /// Comprobación estática de que `DevTools` es `Send + Sync` (el hook del
    /// inspector corre en el hilo que hizo el `set`, que puede ser un worker).
    fn assert_send_sync<T: Send + Sync>(_: &T) {}

    /// Comprobación estática de `Clone` (clonar comparte historial).
    fn assert_clone<T: Clone>(_: &T) {}

    /// 1. Cada cambio real se registra con seq 1, 2, …; el set que no cambia
    ///    el valor (skip por igualdad) no pasa por `push` y NO registra. El
    ///    inspector firea en el push, así que no hace falta drenar el runtime
    ///    para ver el historial.
    #[test]
    fn records_every_change_with_seq() {
        let hub = isolated_hub();
        let tools = DevTools::attach_hub(Arc::clone(&hub));
        let s = Signal::new_in(0_i32, Arc::clone(&hub));

        assert!(s.set(1), "0 → 1 es cambio real");
        assert!(s.set(2), "1 → 2 es cambio real");
        // Mismo valor: `set` retorna false y no encola — el hook no se invoca.
        assert!(!s.set(2), "set al mismo valor es no-op");
        assert_eq!(tools.len(), 2, "solo los DOS cambios reales");

        let events = tools.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[1].seq, 2);
        // Ambos eventos corresponden a la MISMA señal (la única del hub).
        assert_eq!(events[0].signal, events[1].signal);
        // Sin nombre registrado: `None`.
        assert_eq!(events[0].name, None);
        assert_eq!(events[1].name, None);
    }

    /// 2. El nombre registrado con `set_name` ANTES de los sets aparece en
    ///    los eventos; una segunda señal SIN nombre registra `None` en el
    ///    mismo historial (el nombre es por señal, no por hub).
    #[test]
    fn names_appear_when_registered() {
        let hub = isolated_hub();
        let tools = DevTools::attach_hub(Arc::clone(&hub));
        let s = Signal::new_in(0_i32, Arc::clone(&hub));

        s.set_name("contador");
        assert!(s.set(1));
        assert!(s.set(2));

        // Señal anónima sobre el mismo hub inspeccionado.
        let anon = Signal::new_in(0_i32, Arc::clone(&hub));
        assert!(anon.set(10));

        let events = tools.events();
        assert_eq!(events.len(), 3, "dos cambios de `s` + uno de `anon`");
        assert_eq!(events[0].name.as_deref(), Some("contador"));
        assert_eq!(events[1].name.as_deref(), Some("contador"));
        assert_eq!(events[2].name, None, "la señal sin nombre registra None");
    }

    /// 3. `clear` vacía el historial pero el seq sigue creciendo: el evento
    ///    posterior al clear lleva seq=3 (continúa la cuenta global).
    #[test]
    fn clear_keeps_seq_growing() {
        let hub = isolated_hub();
        let tools = DevTools::attach_hub(Arc::clone(&hub));
        let s = Signal::new_in(0_i32, Arc::clone(&hub));

        assert!(s.set(1));
        assert!(s.set(2));
        assert_eq!(tools.len(), 2);

        tools.clear();
        assert!(tools.is_empty(), "clear dejó el historial vacío");

        assert!(s.set(3));
        let events = tools.events();
        assert_eq!(events.len(), 1, "solo el cambio posterior al clear");
        assert_eq!(events[0].seq, 3, "el seq NO se reinicia con clear");
    }

    /// 4. `detach` congela el DevTools (deja de registrar; el historial
    ///    queda); re-attach sobre el mismo hub crea un DevTools NUEVO con
    ///    historial y contador propios (el viejo no se reactiva).
    #[test]
    fn detach_stops_recording() {
        let hub = isolated_hub();
        let tools = DevTools::attach_hub(Arc::clone(&hub));
        let s = Signal::new_in(0_i32, Arc::clone(&hub));

        assert!(s.set(1));
        assert_eq!(tools.len(), 1);

        tools.detach();
        assert!(s.set(2), "el set sigue cambiando la señal");
        assert_eq!(tools.len(), 1, "tras detach el historial quedó congelado");

        // Re-attach: slot nuevo, historial NUEVO y seq desde 1.
        let tools2 = DevTools::attach_hub(Arc::clone(&hub));
        assert!(tools2.is_empty(), "el nuevo DevTools arranca sin historial");
        assert!(s.set(3));
        assert_eq!(tools2.len(), 1, "el nuevo hook sí registra");
        assert_eq!(tools2.events()[0].seq, 1, "contador propio, arranca en 1");
        // El viejo sigue congelado: su hook fue reemplazado en el slot.
        assert_eq!(tools.len(), 1, "el DevTools viejo no ve los cambios nuevos");
    }

    /// 5. Los `set`/`update` sin cambio real se descartan por igualdad ANTES
    ///    del push, así que no generan eventos.
    #[test]
    fn deduped_set_does_not_record() {
        let hub = isolated_hub();
        let tools = DevTools::attach_hub(Arc::clone(&hub));
        let s = Signal::new_in(0_i32, Arc::clone(&hub));

        assert!(s.set(5), "0 → 5 registra");
        assert_eq!(tools.len(), 1);
        assert!(!s.set(5), "5 → 5 es no-op");
        assert_eq!(tools.len(), 1, "el set deduplicado no registra");
        // `update` sin cambio real también retorna None sin push.
        assert_eq!(s.update(|_valor| {}), None);
        assert_eq!(tools.len(), 1, "el update no-op tampoco registra");
    }

    /// 6. Clonar comparte el historial: lo que ve uno lo ve el otro, y las
    ///    operaciones mutadoras (`clear`) desde un clon afectan a ambos.
    #[test]
    fn clone_shares_history() {
        let hub = isolated_hub();
        let tools = DevTools::attach_hub(Arc::clone(&hub));
        let s = Signal::new_in(0_i32, Arc::clone(&hub));

        assert!(s.set(1));
        let clon = tools.clone();
        assert_eq!(clon.len(), 1);
        assert_eq!(
            clon.events(),
            tools.events(),
            "el clon ve el mismo historial"
        );

        // Cambio posterior visible en AMBOS (el hook escribe en el Arc común).
        assert!(s.set(2));
        assert_eq!(clon.len(), 2, "el clon ve el cambio nuevo");
        assert_eq!(tools.len(), 2);
        assert_eq!(clon.events(), tools.events());

        // clear desde el clon vacía para los dos.
        clon.clear();
        assert!(tools.is_empty(), "el clear del clon vació el original");
        assert_eq!(clon.len(), 0);
    }

    /// 7. `attach()` sobre el hub default real + comprobaciones estáticas de
    ///    Send/Sync/Clone. Este test va AL FINAL del módulo a propósito: el
    ///    hub default es compartido por TODO el proceso, así que cualquier
    ///    otro test en paralelo que haga `set` sobre señales `Signal::new`
    ///    también aterriza en este historial. Por eso se limpia al entrar y
    ///    se aserta SOLO presencia del cambio propio (marcado con nombre
    ///    único), jamás igualdad exacta de `len`. Al salir se limpia y se
    ///    desinstala el hook para dejar el hub como estaba: si el hook
    ///    quedara instalado, seguiría acumulando en un Vec que nadie
    ///    volvería a leer.
    #[test]
    fn attach_default_hub_and_is_send_sync() {
        let tools = DevTools::attach();
        assert_send_sync(&tools);
        assert_clone(&tools);

        tools.clear();

        // Señal PROBE sobre el hub default, con nombre único del test: el
        // marcador permite encontrar SU cambio aunque el historial tenga
        // ruido de señales ajenas del mismo hub compartido.
        let s = Signal::new(0_i32);
        s.set_name("devtools_default_probe");
        assert!(s.set(1), "0 → 1 es cambio real");

        assert!(!tools.is_empty(), "el cambio propio (o ruido) deja len ≥ 1");
        let propio = tools
            .events()
            .iter()
            .any(|e| e.name.as_deref() == Some("devtools_default_probe"));
        assert!(
            propio,
            "el cambio de la señal propia debe estar en el historial con su nombre"
        );

        // Higiene final: historial vacío y hook desinstalado en el hub
        // compartido (el inspector seguiría registrando cambios ajenos).
        tools.clear();
        tools.detach();
        assert!(tools.is_empty());
    }
}
