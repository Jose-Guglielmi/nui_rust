//! Foco de un editor que vuelve con el resto del estado.
//!
//! Se guarda qué editor registrado tenía el foco y si el teclado estaba
//! visible, nunca su texto. La identidad es la del editor (ruta del scope y
//! nombre), así que siguen sus reglas: páginas, dueño, listas repetidas,
//! `restore: false` y editores sensibles. Al volver, el foco espera a que el
//! editor exista, a que su [`Hold`](super::Hold) se suelte y a que su borrador
//! se aplique; después se pone una sola vez. Cualquier interacción del usuario,
//! o un foco puesto por otro, cancela la espera: el usuario manda.
//!
//! El teclado solo se vuelve a abrir si estaba visible al guardar, la política
//! lo permite ([`FocusRestore::FocusAndKeyboard`]) y la captura es del mismo
//! proceso: una recreación de la Activity. Tras la muerte del proceso el editor
//! queda enfocado con el teclado cerrado, y un toque lo abre.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use engine::tree::{WidgetId, WidgetTree};

use super::slot::{Data, FocusData, Kind, Scalar, Slot, Value};
use super::{EntryKey, Inner, RestorationRegistry, Target, editor, mounted_slots, target};

/// Primer carácter del nombre de una entrada de foco.
pub(super) const PREFIX: char = '\u{3}';

pub(super) const KIND: Kind = Kind {
    scalar: Scalar::Focus,
    depth: 0,
};

/// Qué hace la restauración con el foco
/// ([`Config::focus`](super::Config::focus)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FocusRestore {
    /// El foco no se guarda ni vuelve.
    Off,
    /// El editor vuelve a tener el foco, con el teclado cerrado.
    FocusOnly,
    /// Como [`Self::FocusOnly`] y, además, el teclado se vuelve a abrir si
    /// estaba visible y la Activity se recreó sin que muriera el proceso. Es
    /// la opción por omisión.
    #[default]
    FocusAndKeyboard,
}

/// En qué punto está la restauración del foco
/// ([`RestorationRegistry::focus_phase`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FocusPhase {
    /// No hay foco que restaurar.
    #[default]
    Idle,
    /// Hay una captura retenida hasta que se confirme el dueño.
    AwaitingOwner,
    /// El foco espera a que se monte su página o su editor.
    AwaitingWidget,
    /// El editor espera a su modelo ([`Hold`](super::Hold)) o a su borrador.
    AwaitingData,
    /// El editor recibió el foco.
    Applied,
    /// El usuario actuó, o algo enfocó otro widget, antes de aplicarlo.
    Cancelled,
    /// No pudo aplicarse: el editor es sensible, ambiguo, no admite foco,
    /// está oculto o deshabilitado, o la política o el dueño cambiaron.
    Discarded,
}

/// Estado del foco en el registro. Vacío y sin coste si nada tiene el foco.
#[derive(Default)]
pub(super) struct FocusState {
    /// Editor registrado que tiene el foco ahora, con la clave de su entrada
    /// de foco y si el teclado está visible.
    current: Option<(EntryKey, Rc<dyn Slot>, bool)>,
    /// Lo que se vio en el último frame: foco, teclado y registros.
    memo: Option<(Option<WidgetId>, bool, u64)>,
    /// Cambia con cada registro o retiro: el editor enfocado se vuelve a buscar.
    pub(super) revision: u64,
    /// Widget de cada editor registrado → su clave, al día con `revision`.
    /// Se rehace solo cuando cambia el foco tras un registro o un retiro.
    index: Option<(u64, HashMap<WidgetId, EntryKey>)>,
    /// Entrada cargada que espera aplicarse; su valor está en `pending`.
    pending: Option<EntryKey>,
    /// Interacciones del usuario al empezar a esperar.
    baseline: Option<u64>,
    phase: FocusPhase,
}

impl FocusState {
    /// Se cargó una entrada de foco.
    pub(super) fn loaded(&mut self, key: EntryKey) {
        self.pending = Some(key);
        self.baseline = None;
        self.phase = FocusPhase::AwaitingWidget;
    }

    /// Los registros cambiaron: el editor enfocado se busca otra vez, y hasta
    /// entonces no se guarda ninguno.
    pub(super) fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.current = None;
    }
}

/// Marca aleatoria de este proceso: igual en todas sus generaciones y distinta
/// tras la muerte del proceso. No identifica al dispositivo ni a la cuenta.
pub(super) fn process_token() -> u64 {
    static TOKEN: OnceLock<u64> = OnceLock::new();
    *TOKEN.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            hasher.write_u128(now.as_nanos());
        }
        hasher.finish()
    })
}

/// Clave de la entrada de foco del editor con la clave `key`.
fn focus_key(key: &EntryKey) -> Option<EntryKey> {
    let name = key.id.strip_prefix(editor::PREFIX)?;
    Some(EntryKey {
        path: Rc::clone(&key.path),
        id: format!("{PREFIX}{name}").into(),
    })
}

/// Clave del editor de la entrada de foco `key`.
fn editor_key(key: &EntryKey) -> Option<EntryKey> {
    let name = key.id.strip_prefix(PREFIX)?;
    Some(EntryKey {
        path: Rc::clone(&key.path),
        id: format!("{}{name}", editor::PREFIX).into(),
    })
}

impl Inner {
    /// Editor registrado, único en su identidad, cuyo widget es `widget`.
    fn focused_editor(&mut self, widget: WidgetId) -> Option<(EntryKey, Rc<dyn Slot>)> {
        let revision = self.focus.revision;
        if self
            .focus
            .index
            .as_ref()
            .is_none_or(|(seen, _)| *seen != revision)
        {
            let mut index = HashMap::new();
            for (key, entries) in &self.live {
                if key.id.starts_with(editor::PREFIX) {
                    for entry in entries {
                        if let Some((own, _)) = entry.slot.focus_target() {
                            index.insert(own, key.clone());
                        }
                    }
                }
            }
            self.focus.index = Some((revision, index));
        }
        let key = self.focus.index.as_ref()?.1.get(&widget)?;
        // Vivo, montado y único: lo mismo que pide una captura.
        let Target::One(slot) = target(mounted_slots(self.live.get(key)?)) else {
            return None;
        };
        let (own, _) = slot.focus_target()?;
        (own == widget).then(|| Some((focus_key(key)?, slot)))?
    }

    /// Entrada de foco para una captura, si el editor enfocado participa.
    pub(super) fn focus_entry(&self) -> Option<(EntryKey, Value)> {
        if self.config.focus == FocusRestore::Off {
            return None;
        }
        let (key, slot, keyboard) = self.focus.current.as_ref()?;
        let allowed = slot.is_alive()
            && !slot.is_sensitive()
            && slot.focus_target().is_some_and(|(_, allowed)| allowed)
            && !self.in_repeated_list(&key.path);
        allowed.then(|| {
            let value = Value {
                some: 0,
                data: Data::Focus(FocusData {
                    keyboard: *keyboard,
                    process: process_token(),
                }),
            };
            (key.clone(), value)
        })
    }

    /// Descarta el foco que espera, si es del editor `key`.
    pub(super) fn discard_focus_of(&mut self, key: &EntryKey) {
        if let Some(focus) = focus_key(key)
            && self.focus.pending.as_ref() == Some(&focus)
        {
            self.pending.remove(&focus);
            self.focus.pending = None;
            self.focus.phase = FocusPhase::Discarded;
            self.stats.focus_discarded += 1;
        }
    }

    fn end_focus(&mut self, phase: FocusPhase) {
        if let Some(key) = self.focus.pending.take() {
            self.pending.remove(&key);
        }
        self.focus.phase = phase;
        match phase {
            FocusPhase::Cancelled => self.stats.focus_cancelled += 1,
            FocusPhase::Discarded => self.stats.focus_discarded += 1,
            _ => {}
        }
    }
}

impl RestorationRegistry {
    /// Anota qué editor tiene el foco y si el teclado está visible. Cada
    /// frame; solo busca el editor cuando cambia el foco o los registros.
    pub(super) fn track_focus(&self, tree: &WidgetTree) {
        let Ok(mut inner) = self.0.inner.try_borrow_mut() else {
            return;
        };
        if inner.closed || inner.config.focus == FocusRestore::Off {
            inner.focus.current = None;
            return;
        }
        let focused = tree.focused();
        // Visible y pedido por el editor enfocado: si el usuario lo cerró,
        // el motor ya no lo pide.
        let keyboard = focused.is_some() && tree.keyboard_visible() && tree.ime_active() == focused;
        let memo = (focused, keyboard, inner.focus.revision);
        if inner.focus.memo == Some(memo) {
            return;
        }
        let moved = inner.focus.memo.map(|(before, ..)| before) != Some(focused);
        inner.focus.memo = Some(memo);
        let current = focused.and_then(|widget| inner.focused_editor(widget));
        inner.focus.current = current.map(|(key, slot)| (key, slot, keyboard));
        // Otro foco gana a uno que todavía espera.
        if moved && focused.is_some() && inner.focus.pending.is_some() {
            inner.end_focus(FocusPhase::Cancelled);
        }
    }

    /// Aplica el foco cargado cuando su editor está listo. Nunca pide frames:
    /// lo que espera (montaje, modelo, borrador) ya provoca uno.
    pub(super) fn settle_focus(&self, tree: &mut WidgetTree) {
        let (widget, keyboard) = {
            let Ok(mut inner) = self.0.inner.try_borrow_mut() else {
                return;
            };
            let Some(key) = inner.focus.pending.clone() else {
                return;
            };
            // Lo descartó un cambio de dueño, `forget`, la pila o la edad.
            let Some(saved) = inner.pending.get(&key) else {
                inner.focus.pending = None;
                inner.focus.phase = FocusPhase::Discarded;
                inner.stats.focus_discarded += 1;
                return;
            };
            let Data::Focus(data) = saved.value.data else {
                inner.end_focus(FocusPhase::Discarded);
                return;
            };
            if inner.config.focus == FocusRestore::Off || inner.in_repeated_list(&key.path) {
                inner.end_focus(FocusPhase::Discarded);
                return;
            }
            let serial = tree.user_interaction_serial();
            match inner.focus.baseline {
                None => inner.focus.baseline = Some(serial),
                Some(baseline) if baseline != serial => {
                    inner.end_focus(FocusPhase::Cancelled);
                    return;
                }
                Some(_) => {}
            }
            if tree.focused().is_some() {
                inner.end_focus(FocusPhase::Cancelled);
                return;
            }
            let Some(editor) = editor_key(&key) else {
                inner.end_focus(FocusPhase::Discarded);
                return;
            };
            let slot = match target(inner.slots(&editor)) {
                Target::None => {
                    inner.focus.phase = FocusPhase::AwaitingWidget;
                    return;
                }
                Target::Ambiguous => {
                    inner.end_focus(FocusPhase::Discarded);
                    return;
                }
                Target::One(slot) => slot,
            };
            // Primero el modelo y el borrador: un editor enfocado ya no los
            // acepta.
            if inner.is_held(&key.path)
                || inner.pending.contains_key(&editor)
                || inner.deferred.contains(&editor)
            {
                inner.focus.phase = FocusPhase::AwaitingData;
                return;
            }
            let Some((widget, allowed)) = slot.focus_target() else {
                inner.end_focus(FocusPhase::Discarded);
                return;
            };
            if !allowed || slot.is_sensitive() || !slot.is_alive() {
                inner.end_focus(FocusPhase::Discarded);
                return;
            }
            let keyboard = data.keyboard
                && inner.config.focus == FocusRestore::FocusAndKeyboard
                && data.process == process_token();
            inner.pending.remove(&key);
            inner.focus.pending = None;
            (widget, keyboard)
        };
        // Sin el registro prestado: los handlers de foco son código de la app.
        let applied = tree.restore_focus(widget, keyboard);
        if let Ok(mut inner) = self.0.inner.try_borrow_mut() {
            if applied {
                inner.focus.phase = FocusPhase::Applied;
                inner.stats.focus_restored += 1;
                inner.stats.focus_keyboard += usize::from(keyboard);
            } else {
                inner.focus.phase = FocusPhase::Discarded;
                inner.stats.focus_discarded += 1;
            }
        }
    }

    /// En qué punto está la restauración del foco.
    #[must_use]
    pub fn focus_phase(&self) -> FocusPhase {
        let inner = self.0.inner.borrow();
        if inner.focus.pending.is_none() && inner.held.is_some() {
            return FocusPhase::AwaitingOwner;
        }
        inner.focus.phase
    }
}
