//! Estado de edición de `TextField` y `TextArea` como una entrada más del
//! registro.
//!
//! Un editor guarda la huella del valor del modelo sobre el que se escribió
//! (`base`), la huella de su texto (`draft`) y, solo si difieren, ese texto.
//! Al volver se aplica la regla de tres vías:
//!
//! | Modelo al restaurar | Resultado |
//! |---|---|
//! | Igual al borrador | Cursor y selección |
//! | Igual a la base | Borrador, cursor y selección |
//! | Otro | Conflicto: se queda el modelo, sin cursor ni selección |
//!
//! Restaurar no es una edición: no pasa por `on_change`, no enfoca ni abre el
//! teclado, y si el editor está enlazado a una señal, la señal recibe el
//! borrador con un `set` normal.

use std::cell::Cell;
use std::rc::Rc;

use engine::state::{Signal, WeakSignal};
use engine::tree::{WidgetId, WidgetTree};

use super::slot::{Applied, Data, EditorData, Kind, Read, Scalar, Slot, Value};

/// Primer carácter de la identidad de un editor dentro de su scope. Separa
/// los editores de los nombres de [`super::value`], que no pueden empezar así.
pub(super) const PREFIX: char = '\u{1}';

/// Huella FNV-1a de 64 bits del UTF-8. Estable entre compilaciones y
/// procesos. Solo compara textos de un mismo campo: no autentica nada, y una
/// colisión (probabilidad 2⁻⁶⁴ entre dos textos al azar) haría tratar como
/// iguales dos textos distintos.
pub(crate) fn fingerprint(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Lo que el registro necesita de un editor montado. No lo mantiene vivo.
pub(crate) trait EditorAccess {
    /// Widget del editor en el árbol de esta generación.
    fn widget(&self) -> WidgetId;
    /// La restauración puede devolverle el foco (`restore_focus`).
    fn restores_focus(&self) -> bool;
    /// Distingue editores vivos.
    fn address(&self) -> usize;
    fn is_alive(&self) -> bool;
    /// El editor es sensible o lo es una señal enlazada.
    fn holds_sensitive(&self) -> bool;
    /// Texto confirmado (sin composición IME) y `(ancla, cursor)` en `char`.
    fn inspect(&self, visit: &mut dyn FnMut(&str, usize, usize));
    /// Revisión del texto confirmado.
    fn revision(&self) -> Option<u64>;
    /// Tiene el foco o una composición en curso: no se toca.
    fn busy(&self, tree: &WidgetTree) -> bool;
    /// Sustituye el texto (si `text` no es `None`) y la selección sin emitir
    /// `on_change`, sin enfocar y sin abrir el teclado.
    fn restore(&self, tree: &mut WidgetTree, text: Option<&str>, anchor: usize, caret: usize);
    fn track(&self) -> Rc<Track>;
    /// Confirma lo que el teclado está componiendo. No emite `on_change`.
    #[cfg(debug_assertions)]
    fn commit_composition(&self);
}

/// Base del borrador de un editor: el último valor que le llegó del modelo, no
/// del usuario. Vive en el control y solo trabaja si el editor participa.
#[derive(Default)]
pub(crate) struct Track {
    active: Cell<bool>,
    /// Huella y bytes de la base.
    base: Cell<(u64, u64)>,
    /// Revisión del editor tras el último valor del modelo.
    model_revision: Cell<u64>,
}

impl Track {
    /// El editor participa desde ahora: su texto actual es la base.
    fn start(&self, editor: &dyn EditorAccess) {
        self.active.set(true);
        let revision = editor.revision().unwrap_or(0);
        editor.inspect(&mut |text, _, _| self.synced(text, revision));
    }

    /// El modelo escribió `text` en el editor, que quedó en `revision`.
    pub(crate) fn synced(&self, text: &str, revision: u64) {
        if self.active.get() {
            self.base.set((fingerprint(text), text.len() as u64));
            self.model_revision.set(revision);
        }
    }
}

/// Señal que el editor muestra (`bind`), con su dirección.
pub(crate) type Model = (WeakSignal<String>, usize);

/// Editor registrado.
pub(super) struct EditorSlot {
    editor: Rc<dyn EditorAccess>,
    kind: Kind,
    model: Option<Model>,
}

impl EditorSlot {
    pub(super) fn new(
        editor: Rc<dyn EditorAccess>,
        area: bool,
        model: Option<&Signal<String>>,
    ) -> Self {
        editor.track().start(&*editor);
        Self::attached(
            editor,
            area,
            model.map(|signal| (signal.downgrade(), signal.state_address())),
        )
    }

    fn attached(editor: Rc<dyn EditorAccess>, area: bool, model: Option<Model>) -> Self {
        Self {
            editor,
            kind: Kind {
                scalar: if area { Scalar::Area } else { Scalar::Field },
                depth: 0,
            },
            model,
        }
    }

    fn model(&self) -> Option<Signal<String>> {
        self.model.as_ref().and_then(|(signal, _)| signal.upgrade())
    }

    /// Nadie escribió en el editor desde el último valor del modelo.
    fn untouched(&self) -> bool {
        self.editor.revision() == Some(self.editor.track().model_revision.get())
    }

    /// Texto del modelo: la señal si hay `bind`; si no, el propio editor.
    fn current(&self) -> Option<String> {
        match self.model() {
            Some(signal) => Some(signal.get()),
            None => {
                let mut out = None;
                self.editor
                    .inspect(&mut |text, _, _| out = Some(text.to_owned()));
                out
            }
        }
    }

    /// Regla de tres vías entre el modelo actual y lo guardado.
    fn merge(&self, saved: &EditorData, tree: &mut WidgetTree) -> Applied {
        let Some(current) = self.current() else {
            return Applied::Dead;
        };
        let print = fingerprint(&current);
        let same_draft =
            print == saved.draft && saved.text.as_deref().is_none_or(|text| *text == *current);
        let same_base = print == saved.base && current.len() as u64 == saved.base_len;
        let text = match (&saved.text, same_draft, same_base) {
            // El modelo ya tiene el borrador: solo la selección.
            (_, true, _) => current,
            (Some(draft), false, true) => draft.to_string(),
            (Some(_), false, false) => return Applied::Conflict,
            (None, false, _) => return Applied::Stale,
        };
        let len = text.chars().count();
        let (anchor, caret) = (clamp(saved.anchor, len), clamp(saved.caret, len));
        // Primero la señal: su `bind` encontrará el editor ya igual y no hará
        // nada, así que tampoco hay `on_change`.
        if let Some(signal) = self.model() {
            signal.set(text.clone());
        }
        let mut shown = None;
        self.editor
            .inspect(&mut |now, _, _| shown = Some(now == text));
        let replace = (shown == Some(false)).then_some(text.as_str());
        self.editor.restore(tree, replace, anchor, caret);
        let track = self.editor.track();
        track.base.set((saved.base, saved.base_len));
        track
            .model_revision
            .set(self.editor.revision().unwrap_or_default());
        Applied::Restored
    }
}

fn clamp(position: u64, len: usize) -> usize {
    usize::try_from(position).map_or(len, |position| position.min(len))
}

impl Slot for EditorSlot {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn focus_target(&self) -> Option<(WidgetId, bool)> {
        Some((self.editor.widget(), self.editor.restores_focus()))
    }

    fn address(&self) -> usize {
        self.editor.address()
    }

    fn is_alive(&self) -> bool {
        self.editor.is_alive()
    }

    fn is_sensitive(&self) -> bool {
        self.editor.holds_sensitive() || self.model().is_some_and(|signal| signal.is_sensitive())
    }

    fn linked(&self) -> Option<usize> {
        self.model.as_ref().map(|(_, address)| *address)
    }

    fn read(&self, max_text: usize) -> Read {
        self.read_with(max_text, false)
    }

    fn read_with(&self, max_text: usize, elsewhere: bool) -> Read {
        if !self.is_alive() {
            return Read::Dead;
        }
        if self.is_sensitive() {
            return Read::Sensitive;
        }
        let (base, base_len) = self.editor.track().base.get();
        let untouched = self.untouched();
        let mut read = Read::Dead;
        self.editor.inspect(&mut |text, anchor, caret| {
            // Distinta longitud basta para saber que cambió, sin recorrerlo.
            let print = (text.len() as u64 == base_len).then(|| fingerprint(text));
            let carry = print != Some(base) && !elsewhere;
            read = if carry && text.len() > max_text {
                Read::Large {
                    len: text.len(),
                    untouched,
                }
            } else {
                let draft = print.unwrap_or_else(|| fingerprint(text));
                Read::Value {
                    value: Value {
                        some: 0,
                        data: Data::Editor(EditorData {
                            base,
                            base_len,
                            draft,
                            text: carry.then(|| text.into()),
                            anchor: anchor as u64,
                            caret: caret as u64,
                        }),
                    },
                    untouched,
                }
            };
        });
        // Pudo marcarse mientras se leía.
        if self.is_sensitive() {
            return Read::Sensitive;
        }
        read
    }

    fn apply(&self, value: &Value, tree: &mut WidgetTree) -> Applied {
        let Data::Editor(saved) = &value.data else {
            return Applied::Incompatible;
        };
        if !self.is_alive() {
            return Applied::Dead;
        }
        if self.is_sensitive() {
            return Applied::Sensitive;
        }
        #[cfg(debug_assertions)]
        if self
            .model
            .as_ref()
            .is_some_and(|(_, address)| crate::hot_state::restored(*address))
        {
            return Applied::Superseded;
        }
        // El usuario ya escribió, o el editor tiene el foco o una composición.
        if !self.untouched() || self.editor.busy(tree) {
            return Applied::Superseded;
        }
        self.merge(saved, tree)
    }

    fn follow_model(&self, tree: &mut WidgetTree) {
        let Some(signal) = self.model() else {
            return;
        };
        if !self.is_alive() || self.is_sensitive() || !self.untouched() || self.editor.busy(tree) {
            return;
        }
        let text = signal.get();
        let mut shown = None;
        self.editor
            .inspect(&mut |now, _, _| shown = Some(now == text));
        if shown == Some(false) {
            let end = text.chars().count();
            self.editor.restore(tree, Some(&text), end, end);
            let revision = self.editor.revision().unwrap_or_default();
            self.editor.track().synced(&text, revision);
        }
    }
}

/// Edición de un editor que se desmonta, para el que ocupa su lugar en el mismo
/// proceso. Es lo mismo que guarda el registro, sin pasar por él ni por NRS.
///
/// Un editor sensible no produce ninguna: ni texto, ni huella, ni posiciones.
#[cfg(debug_assertions)]
pub(crate) struct Carried {
    kind: Kind,
    data: EditorData,
    model: Option<Model>,
}

#[cfg(debug_assertions)]
impl EditorSlot {
    /// La palabra a medio componer es del usuario y su editor desaparece: pasa
    /// al texto y, si el modelo tenía el texto anterior, también al modelo.
    fn confirm_composition(&self) {
        let text = || {
            let mut out = String::new();
            self.editor
                .inspect(&mut |text, _, _| text.clone_into(&mut out));
            out
        };
        let before = text();
        self.editor.commit_composition();
        let after = text();
        if let Some(signal) = self.model()
            && after != before
            && signal.get() == before
        {
            signal.set(after);
        }
    }
}

#[cfg(debug_assertions)]
impl Carried {
    /// El editor participa en los traslados del hot reload aunque la app no
    /// active la restauración. No toca al que ya participa.
    pub(crate) fn track(editor: &dyn EditorAccess) {
        let track = editor.track();
        if !track.active.get() {
            track.start(editor);
        }
    }

    pub(crate) fn take(
        editor: Rc<dyn EditorAccess>,
        area: bool,
        model: Option<Model>,
    ) -> Option<Self> {
        let slot = EditorSlot::attached(editor, area, model);
        if !slot.is_alive() || slot.is_sensitive() {
            return None;
        }
        slot.confirm_composition();
        let Read::Value { value, .. } = slot.read_with(usize::MAX, false) else {
            return None;
        };
        let Data::Editor(data) = value.data else {
            return None;
        };
        Some(Self {
            kind: slot.kind,
            data,
            model: slot.model,
        })
    }

    /// Señal del editor desmontado, si algo la mantiene viva.
    pub(crate) fn model(&self) -> Option<Signal<String>> {
        self.model.as_ref().and_then(|(signal, _)| signal.upgrade())
    }

    /// Entrega la edición al editor nuevo, recién construido: nadie pudo
    /// escribir en él todavía.
    ///
    /// Con la misma señal manda su valor, y solo se trasladan las posiciones si
    /// es el texto que se editaba. Otra señal solo recibe el borrador si nació
    /// con el editor nuevo (`fresh`): si ya existía, es la de otro registro.
    /// Devuelve si se trasladó.
    pub(crate) fn give(
        &self,
        editor: Rc<dyn EditorAccess>,
        area: bool,
        model: Option<Model>,
        fresh: impl FnOnce(&Signal<String>) -> bool,
        tree: &mut WidgetTree,
    ) -> bool {
        let slot = EditorSlot::attached(editor, area, model);
        if slot.kind != self.kind || !slot.is_alive() || slot.is_sensitive() {
            return false;
        }
        match (&self.model, &slot.model) {
            (Some((_, before)), Some((_, now))) if before == now => {
                let edited = (slot.current())
                    .is_some_and(|current| fingerprint(&current) == self.data.draft);
                if !edited {
                    return false;
                }
            }
            (_, None) => {}
            (_, Some(_)) => {
                if !slot.model().is_some_and(|signal| fresh(&signal)) {
                    return false;
                }
            }
        }
        slot.merge(&self.data, tree) == Applied::Restored
    }
}
