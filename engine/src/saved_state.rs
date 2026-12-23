//! Estado de interfaz que guarda la plataforma, como bytes opacos.
//!
//! Android entrega a cada Activity lo que guardó en `onSaveInstanceState` y se
//! lo vuelve a pedir cada vez que la pasa a segundo plano. El motor no
//! interpreta esos bytes: los recibe al arrancar la generación y, cuando Android
//! guarda, pide los nuevos a quien los produce. En la práctica es
//! `ui::restore::RestorationRegistry`, que decide qué entra, quién puede
//! recuperarlo y con qué límites. Una app sin ese registro no instala nada y
//! funciona como antes.
//!
//! ```no_run
//! use engine::saved_state::{self, PlatformState};
//!
//! // Dentro de `build_ui`, antes de montar:
//! match saved_state::take_platform_state() {
//!     PlatformState::Bytes(bytes) => { let _ = bytes; /* cargar */ }
//!     PlatformState::Pending => { /* volver a mirar en un frame posterior */ }
//!     _ => {}
//! }
//! // Lo que devuelva el handler sustituye al estado guardado de la Activity.
//! saved_state::set_save_handler(|| Vec::new()).ok();
//! ```
//!
//! Todo ocurre en el hilo del motor. En escritorio no hay estado de plataforma:
//! [`take_platform_state`] devuelve [`PlatformState::Absent`] y el handler no se
//! llama nunca, pero [`presented_frames`] funciona igual.
//!
//! El lado del runner es [`SavedStateHost`]: lo crea la `App` del motor y en
//! Android lo conecta con `MainEvent::Resume` y `MainEvent::SaveState` del fork
//! de winit.

use std::cell::RefCell;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// Lo que la plataforma restauró para esta generación.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlatformState {
    /// La plataforma todavía no lo dijo. Puede llegar en una vuelta posterior.
    Pending,
    /// No hay nada: arranque limpio, otra plataforma o ya se entregó.
    Absent,
    /// Bytes guardados por una generación anterior, tal cual.
    Bytes(Vec<u8>),
}

impl fmt::Debug for PlatformState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Nunca el contenido: puede ser estado de la app.
        match self {
            Self::Pending => f.write_str("Pending"),
            Self::Absent => f.write_str("Absent"),
            Self::Bytes(bytes) => write!(f, "Bytes({} B)", bytes.len()),
        }
    }
}

/// No hay un motor en este hilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoEngineThread;

impl fmt::Display for NoEngineThread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no hay un motor en este hilo")
    }
}

impl std::error::Error for NoEngineThread {}

/// Contadores de una generación. No incluyen bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedStateStats {
    /// Bytes que entregó la plataforma al arrancar.
    pub restored_bytes: usize,
    /// Peticiones de guardado atendidas.
    pub saves: u64,
    /// Bytes del último guardado (0 = se borró).
    pub last_saved_bytes: usize,
    /// Duración del último handler de guardado.
    pub last_save: Duration,
    /// Duración máxima del handler de guardado.
    pub max_save: Duration,
    /// Frames presentados en la superficie.
    pub presented_frames: u64,
    /// Handlers de guardado que entraron en pánico.
    pub save_panics: u64,
}

type SaveHandler = Box<dyn FnMut() -> Vec<u8>>;

#[derive(Default)]
struct HostInner {
    state: Delivery,
    handler: Option<SaveHandler>,
    /// Sube al instalar o quitar el handler: uno que corre no puede
    /// reinstalarse sobre otro más nuevo.
    handler_version: u64,
    poisoned: bool,
    closed: bool,
    stats: SavedStateStats,
}

#[derive(Default)]
enum Delivery {
    #[default]
    Pending,
    Ready(Option<Vec<u8>>),
    Taken,
}

thread_local! {
    static ACTIVE: RefCell<Weak<RefCell<HostInner>>> = const { RefCell::new(Weak::new()) };
}

fn active() -> Option<Rc<RefCell<HostInner>>> {
    ACTIVE.with(|active| active.borrow().upgrade())
}

/// Entrega, una sola vez, lo que la plataforma restauró para esta generación.
///
/// Debe llamarse en el hilo del motor, idealmente dentro de `build_ui`, antes
/// de montar nada. Sin motor en este hilo devuelve [`PlatformState::Absent`].
#[must_use]
pub fn take_platform_state() -> PlatformState {
    let Some(host) = active() else {
        return PlatformState::Absent;
    };
    let Ok(mut inner) = host.try_borrow_mut() else {
        return PlatformState::Pending;
    };
    if inner.closed {
        return PlatformState::Absent;
    }
    match std::mem::replace(&mut inner.state, Delivery::Taken) {
        Delivery::Pending => {
            inner.state = Delivery::Pending;
            PlatformState::Pending
        }
        Delivery::Ready(Some(bytes)) => PlatformState::Bytes(bytes),
        Delivery::Ready(None) | Delivery::Taken => PlatformState::Absent,
    }
}

/// Instala quien produce los bytes cada vez que la plataforma guarda.
///
/// Corre en el hilo del motor mientras el hilo principal de Android espera en
/// `onSaveInstanceState`: debe ser rápido y no esperar a disco ni a red. Lo que
/// devuelva sustituye al estado guardado de la Activity; vacío lo borra. Un
/// pánico se contiene: ese guardado y los siguientes de la generación quedan
/// vacíos. El handler se suelta al terminar la generación.
///
/// # Errors
/// [`NoEngineThread`] si no hay un motor en este hilo.
pub fn set_save_handler(handler: impl FnMut() -> Vec<u8> + 'static) -> Result<(), NoEngineThread> {
    let host = active().ok_or(NoEngineThread)?;
    let mut inner = host.try_borrow_mut().map_err(|_| NoEngineThread)?;
    if inner.closed {
        return Err(NoEngineThread);
    }
    inner.handler = Some(Box::new(handler));
    inner.handler_version += 1;
    Ok(())
}

/// Quita el handler. La plataforma conserva lo último que se le entregó.
pub fn clear_save_handler() {
    if let Some(host) = active()
        && let Ok(mut inner) = host.try_borrow_mut()
    {
        inner.handler = None;
        inner.handler_version += 1;
    }
}

/// Frames que esta generación presentó en la superficie. `None` sin motor en
/// este hilo.
///
/// Cuenta solo presentaciones aceptadas por la superficie: un frame omitido o
/// fallido no suma. No prueba que el usuario lo viera.
#[must_use]
pub fn presented_frames() -> Option<u64> {
    let host = active()?;
    let inner = host.try_borrow().ok()?;
    Some(inner.stats.presented_frames)
}

/// Contadores de esta generación: tamaños y tiempos, nunca contenido. `None`
/// sin motor en este hilo o si se consultan desde el propio guardado.
#[must_use]
pub fn stats() -> Option<SavedStateStats> {
    let host = active()?;
    let inner = host.try_borrow().ok()?;
    Some(inner.stats)
}

/// Lado del runner: recibe de la plataforma y le entrega.
///
/// Lo crea el motor al construir su `App`. Un runner propio o una prueba puede
/// crearlo también: el último instalado en el hilo es el activo.
#[derive(Clone)]
pub struct SavedStateHost(Rc<RefCell<HostInner>>);

impl fmt::Debug for SavedStateHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SavedStateHost")
            .field(&self.stats())
            .finish()
    }
}

impl SavedStateHost {
    /// Crea el host de una generación y lo publica como activo en este hilo.
    #[must_use]
    pub fn install() -> Self {
        let inner = Rc::new(RefCell::new(HostInner::default()));
        ACTIVE.with(|active| *active.borrow_mut() = Rc::downgrade(&inner));
        Self(inner)
    }

    /// Lo que restauró la plataforma. Solo cuenta la primera entrega.
    pub fn deliver(&self, state: Option<Vec<u8>>) {
        let mut inner = self.0.borrow_mut();
        if matches!(inner.state, Delivery::Pending) {
            inner.stats.restored_bytes = state.as_ref().map_or(0, Vec::len);
            inner.state = Delivery::Ready(state.filter(|bytes| !bytes.is_empty()));
        }
    }

    /// La plataforma pide guardar.
    ///
    /// `Some(bytes)` sustituye lo guardado (vacío lo borra); `None` lo deja
    /// como estaba. Sin handler se conserva lo que había: si la UI no llegó a
    /// montarse, la Activity guarda otra vez lo que recibió y no se pierde.
    pub fn save(&self) -> Option<Vec<u8>> {
        let (mut handler, version) = {
            let mut inner = self.0.borrow_mut();
            if inner.closed || inner.poisoned {
                return Some(Vec::new());
            }
            match inner.handler.take() {
                Some(handler) => (handler, inner.handler_version),
                None => return None,
            }
        };
        let started = Instant::now();
        let result = catch_unwind(AssertUnwindSafe(|| handler()));
        let elapsed = started.elapsed();
        let mut inner = self.0.borrow_mut();
        inner.stats.saves += 1;
        inner.stats.last_save = elapsed;
        inner.stats.max_save = inner.stats.max_save.max(elapsed);
        match result {
            Ok(bytes) => {
                if inner.handler.is_none() && inner.handler_version == version && !inner.closed {
                    inner.handler = Some(handler);
                }
                inner.stats.last_saved_bytes = bytes.len();
                Some(bytes)
            }
            Err(_) => {
                inner.stats.save_panics += 1;
                inner.stats.last_saved_bytes = 0;
                inner.poisoned = true;
                inner.handler = None;
                drop(inner);
                drop(handler);
                Some(Vec::new())
            }
        }
    }

    /// Un frame llegó a la superficie.
    pub fn frame_presented(&self) {
        self.0.borrow_mut().stats.presented_frames += 1;
    }

    /// La generación quedó comprometida (pánico): lo que se guarde desde ahora
    /// es vacío, y el arranque siguiente es limpio.
    pub fn poison(&self) {
        let handler = {
            let Ok(mut inner) = self.0.try_borrow_mut() else {
                return;
            };
            inner.poisoned = true;
            inner.handler.take()
        };
        drop(handler);
    }

    /// Fin de la generación. Suelta el handler; idempotente.
    pub fn close(&self) {
        let handler = {
            let Ok(mut inner) = self.0.try_borrow_mut() else {
                return;
            };
            inner.closed = true;
            inner.state = Delivery::Taken;
            inner.handler.take()
        };
        drop(handler);
    }

    /// Contadores de la generación.
    #[must_use]
    pub fn stats(&self) -> SavedStateStats {
        self.0
            .try_borrow()
            .map(|inner| inner.stats)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn sin_motor_no_hay_estado_ni_frames() {
        ACTIVE.with(|active| *active.borrow_mut() = Weak::new());
        assert_eq!(take_platform_state(), PlatformState::Absent);
        assert_eq!(presented_frames(), None);
        assert_eq!(set_save_handler(Vec::new), Err(NoEngineThread));
    }

    #[test]
    fn los_bytes_se_entregan_una_sola_vez() {
        let host = SavedStateHost::install();
        assert_eq!(take_platform_state(), PlatformState::Pending);
        host.deliver(Some(vec![1, 2, 3]));
        host.deliver(Some(vec![9]));
        assert_eq!(take_platform_state(), PlatformState::Bytes(vec![1, 2, 3]));
        assert_eq!(take_platform_state(), PlatformState::Absent);
        assert_eq!(host.stats().restored_bytes, 3);
    }

    #[test]
    fn entrega_vacia_o_tardia() {
        let host = SavedStateHost::install();
        host.deliver(Some(Vec::new()));
        assert_eq!(take_platform_state(), PlatformState::Absent);
        let late = SavedStateHost::install();
        assert_eq!(take_platform_state(), PlatformState::Pending);
        late.deliver(None);
        assert_eq!(take_platform_state(), PlatformState::Absent);
    }

    #[test]
    fn sin_handler_se_conserva_lo_recibido() {
        let host = SavedStateHost::install();
        host.deliver(Some(vec![7]));
        assert_eq!(host.save(), None, "la UI no se montó: guarda lo recibido");
        let _ = take_platform_state();
        assert_eq!(host.save(), None);
    }

    #[test]
    fn el_handler_produce_cada_guardado() {
        let host = SavedStateHost::install();
        let calls = Rc::new(Cell::new(0_u8));
        let seen = Rc::clone(&calls);
        set_save_handler(move || {
            seen.set(seen.get() + 1);
            vec![seen.get()]
        })
        .unwrap();
        assert_eq!(host.save(), Some(vec![1]));
        assert_eq!(host.save(), Some(vec![2]));
        assert_eq!(host.stats().saves, 2);
        clear_save_handler();
        assert_eq!(host.save(), None);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn un_panico_del_handler_borra_y_envenena() {
        let host = SavedStateHost::install();
        set_save_handler(|| panic!("fallo de QA")).unwrap();
        assert_eq!(host.save(), Some(Vec::new()));
        set_save_handler(|| vec![1]).unwrap();
        assert_eq!(host.save(), Some(Vec::new()), "generación comprometida");
        assert_eq!(host.stats().save_panics, 1);
    }

    #[test]
    fn cuarentena_y_cierre_guardan_vacio_y_sueltan_el_handler() {
        let host = SavedStateHost::install();
        let alive = Rc::new(());
        let held = Rc::clone(&alive);
        set_save_handler(move || {
            let _ = &held;
            vec![1]
        })
        .unwrap();
        host.poison();
        assert_eq!(Rc::strong_count(&alive), 1, "handler soltado");
        assert_eq!(host.save(), Some(Vec::new()));
        let next = SavedStateHost::install();
        next.deliver(Some(vec![5]));
        next.close();
        assert_eq!(take_platform_state(), PlatformState::Absent);
        assert_eq!(next.save(), Some(Vec::new()));
        assert_eq!(set_save_handler(Vec::new), Err(NoEngineThread));
    }

    #[test]
    fn un_handler_puede_sustituirse_mientras_guarda() {
        let host = SavedStateHost::install();
        set_save_handler(|| {
            set_save_handler(|| vec![2]).unwrap();
            vec![1]
        })
        .unwrap();
        assert_eq!(host.save(), Some(vec![1]));
        assert_eq!(host.save(), Some(vec![2]), "manda el más nuevo");
    }

    #[test]
    fn frames_presentados_por_generacion() {
        let host = SavedStateHost::install();
        assert_eq!(presented_frames(), Some(0));
        host.frame_presented();
        assert_eq!(presented_frames(), Some(1));
        let _next = SavedStateHost::install();
        assert_eq!(presented_frames(), Some(0));
    }

    #[test]
    fn debug_no_muestra_bytes() {
        let text = format!("{:?}", PlatformState::Bytes(b"QA_SECRET".to_vec()));
        assert_eq!(text, "Bytes(9 B)");
    }
}
