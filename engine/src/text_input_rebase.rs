//! Comandos del IME que se cruzaron con una edición de Rust (P081).
//!
//! Java emite cada comando sobre la última revisión que aplicó, su **base**.
//! Entre que lo emite y Rust lo recibe, el teclado físico, el dedo o la app
//! pueden haber cambiado el texto o la selección. Aplicar el comando a ciegas
//! pisaría ese cambio; descartarlo perdería lo que la persona escribió.
//!
//! [`JavaMirror`] recuerda qué ediciones locales puede no tener Java y
//! transforma el comando sobre ellas:
//!
//! * la **selección** más nueva es la local;
//! * el **texto** del IME se conserva y va donde el IME lo puso;
//! * la **composición** sigue si ninguna edición local la partió.
//!
//! Es lógica pura: sin árbol, JNI ni relojes.

use std::collections::VecDeque;

use crate::text_edit::TextEditState;
use crate::text_input::{
    ApplyOutcome, Revision, TextInputEditorSnapshot, TextInputOp, TextInputShadow, Utf16Range,
    Utf16Selection, applied_outcome, apply_selection_from_shadow, presentation_text,
};

/// Ediciones locales que se recuerdan una por una entre dos comandos. Más
/// atrás no se sabe qué texto tenía Java: un comando que escribe pide resync.
const MAX_LOCAL_EDITS: usize = 64;

/// Sustituye los bytes `start..end` por `insert`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Splice {
    start: usize,
    end: usize,
    insert: String,
}

impl Splice {
    fn is_insertion(&self) -> bool {
        self.start == self.end
    }

    /// Posición de `at` después de esta edición, para `at >= self.end`.
    fn shift(&self, at: usize) -> usize {
        at - (self.end - self.start) + self.insert.len()
    }

    fn apply(&self, text: &mut String) {
        text.replace_range(self.start..self.end, &self.insert);
    }

    /// Lleva un índice al texto editado. `after` decide el lado cuando cae
    /// justo donde se inserta.
    fn map(&self, at: usize, after: bool) -> usize {
        if at < self.start || (at == self.start && !(self.is_insertion() && after)) {
            at
        } else if at >= self.end {
            self.shift(at)
        } else {
            let tail = (self.end - at).min(self.insert.len());
            self.start + self.insert.len() - tail
        }
    }

    /// Edición única que lleva `from` a `to`, o `None` si son iguales. `caret`
    /// (bytes en `to`) desambigua las repeticiones: lo escrito termina ahí.
    fn between(from: &str, to: &str, caret: usize) -> Option<Self> {
        if from == to {
            return None;
        }
        let tail = &to[caret..];
        let suffix = if from.ends_with(tail) {
            tail.len()
        } else {
            let prefix = common_prefix(from, to);
            common_suffix(&from[prefix..], &to[prefix..])
        };
        let (from_head, to_head) = (&from[..from.len() - suffix], &to[..to.len() - suffix]);
        let start = common_prefix(from_head, to_head);
        Some(Self {
            start,
            end: from_head.len(),
            insert: to_head[start..].to_owned(),
        })
    }
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

fn common_suffix(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

/// Dos ediciones del MISMO texto. Devuelve la del IME sobre el texto ya editado
/// localmente y la local sobre el texto ya editado por el IME; por cualquiera
/// de los dos caminos se llega al mismo resultado.
///
/// Si insertan en el mismo punto va primero la del IME: su composición tiene
/// que quedar contigua. Si se pisan se conservan los dos textos, salvo que el
/// IME reemplace algo que la edición local ya borró.
fn transform(ime: &Splice, local: &Splice) -> (Option<Splice>, Splice) {
    let moved = |edit: &Splice, by: &Splice| Splice {
        start: by.shift(edit.start),
        end: by.shift(edit.end),
        insert: edit.insert.clone(),
    };
    if ime.end <= local.start {
        return (Some(ime.clone()), moved(local, ime));
    }
    if ime.start >= local.end {
        return (Some(moved(ime, local)), local.clone());
    }
    if !ime.is_insertion() && local.start <= ime.start && ime.end <= local.end {
        let local = Splice {
            end: ime.shift(local.end),
            ..local.clone()
        };
        return (None, local);
    }
    let start = ime.start.min(local.start);
    let end = ime.end.max(local.end);
    let insert = format!("{}{}", ime.insert, local.insert);
    let union = |by: &Splice| Splice {
        start,
        end: by.shift(end),
        insert: insert.clone(),
    };
    (Some(union(local)), union(ime))
}

/// Byte de un offset UTF-16, o el final del texto si no existe.
fn byte_at(text: &str, offset: u32) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= offset {
            return byte;
        }
        units += c.len_utf16() as u32;
    }
    text.len()
}

fn utf16_units(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// Resultado de un comando atrasado, listo para el editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RebasedEdit {
    /// Lo que debe quedar, en las mismas unidades que un shadow de Java.
    target: TextInputShadow,
    /// Edición sobre el texto de presentación vigente.
    edit: Option<Splice>,
}

impl RebasedEdit {
    /// Deja el editor como dice [`Self::target`]. El filtro y la normalización
    /// de saltos del campo se aplican igual que en un `commitText`.
    pub(crate) fn apply_to(&self, state: &mut TextEditState) -> ApplyOutcome {
        let mut working = state.duplicate();
        if !self.compose(&mut working) {
            working = state.duplicate();
            working.finish_composition_in_place();
            working.clear_preedit();
            if !self.commit(&mut working) {
                return ApplyOutcome::ResyncRequired;
            }
        }
        let outcome = applied_outcome(state, &working);
        *state = working;
        outcome
    }

    /// Mantiene viva la composición del IME sobre el texto confirmado.
    fn compose(&self, state: &mut TextEditState) -> bool {
        let Some(range) = self.target.composing else {
            return false;
        };
        let text = self.target.text.as_str();
        let (from, to) = (byte_at(text, range.start), byte_at(text, range.end));
        let (head, tail) = (&text[..from], &text[to..]);
        let start = head.chars().count();
        // La misma región sigue compuesta: conserva lo que ya reemplazaba.
        let kept = state.composition_presentation().and_then(|view| {
            let (first, last) = view.preedit_range();
            let shown = view.text();
            let same = first == start
                && shown.starts_with(head)
                && shown.ends_with(tail)
                && shown.chars().count() - last == tail.chars().count();
            state.composition_range().filter(|_| same)
        });
        let replaced = kept.or_else(|| {
            state.finish_composition_in_place();
            let confirmed = state.text();
            let fits = confirmed.len() >= from + tail.len()
                && confirmed.starts_with(head)
                && confirmed.ends_with(tail);
            fits.then(|| (start, state.char_len() - tail.chars().count()))
        });
        let Some(replaced) = replaced else {
            return false;
        };
        state.set_composition(replaced, text[from..to].to_owned(), None);
        presentation_text(state) == text && apply_selection_from_shadow(state, &self.target)
    }

    /// Escribe el resultado como texto confirmado.
    fn commit(&self, state: &mut TextEditState) -> bool {
        let text = self.target.text.as_str();
        let mut selection = [self.target.selection.anchor, self.target.selection.caret]
            .map(|offset| text[..byte_at(text, offset)].chars().count());
        if let Some(edit) = &self.edit {
            let mut expected = state.text().to_owned();
            if edit.end > expected.len() {
                return false;
            }
            edit.apply(&mut expected);
            if expected != text {
                return false;
            }
            let start = state.text()[..edit.start].chars().count();
            let end = start + state.text()[edit.start..edit.end].chars().count();
            let raw = edit.insert.chars().count();
            let kept = state.replace_filtered(start, end, &edit.insert);
            // Lo que el filtro quitó no cuenta para los índices de detrás.
            for index in &mut selection {
                if *index >= start + raw {
                    *index = *index - raw + kept;
                } else if *index > start {
                    *index = (*index).min(start + kept);
                }
            }
        } else if state.text() != text {
            return false;
        }
        state.set_selection(selection[0], selection[1]);
        true
    }
}

/// Qué hacer con un comando recibido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Incoming {
    /// Java tenía el estado vigente: se aplica como siempre.
    Current,
    /// Solo cambiaba selección o composición y Rust tiene algo más nuevo: se
    /// confirma su `seq` sin aplicarlo.
    Superseded,
    /// Se aplica transformado.
    Rebased(RebasedEdit),
    /// Escribía sobre un texto que ya no se conoce.
    Unknown,
}

/// Lo que Java sabe del editor, visto desde Rust.
#[derive(Debug)]
pub(crate) struct JavaMirror {
    /// Texto de la última publicación.
    text: String,
    /// Texto que tiene Java si `edits` no está vacío.
    java: String,
    /// Ediciones locales que Java puede no tener, con la revisión que las
    /// publicó. Cada una se aplica sobre el resultado de la anterior.
    edits: VecDeque<(Revision, Splice)>,
    /// Última revisión con algo que Java no produjo.
    local_revision: Revision,
    /// Revisión más vieja desde la que se puede reconstruir el texto de Java.
    floor: Revision,
}

impl JavaMirror {
    /// Sesión nueva: Java recibe `text` completo.
    pub(crate) fn new(text: String) -> Self {
        Self {
            text,
            java: String::new(),
            edits: VecDeque::new(),
            local_revision: Revision::new(0),
            floor: Revision::new(0),
        }
    }

    /// ¿`text` es el de la última publicación?
    pub(crate) fn has_text(&self, text: &str) -> bool {
        self.text == text
    }

    /// Rust publicó `editor` por un cambio propio.
    pub(crate) fn published(&mut self, revision: Revision, editor: &TextInputEditorSnapshot) {
        self.local_revision = revision;
        self.push_edit(revision, editor);
        while self.edits.len() > MAX_LOCAL_EDITS {
            if let Some((folded, edit)) = self.edits.pop_front() {
                edit.apply(&mut self.java);
                self.floor = folded;
            }
        }
    }

    fn push_edit(&mut self, revision: Revision, editor: &TextInputEditorSnapshot) {
        let caret = byte_at(&editor.text, editor.selection.caret);
        if let Some(edit) = Splice::between(&self.text, &editor.text, caret) {
            if self.edits.is_empty() {
                self.java.clone_from(&self.text);
            }
            self.text.clone_from(&editor.text);
            self.edits.push_back((revision, edit));
        }
    }

    /// Rust publicó `editor` como resultado del comando cuyo shadow era
    /// `shadow`. Si coincide es un eco: Java ya lo sabe.
    pub(crate) fn echoed(
        &mut self,
        revision: Revision,
        editor: &TextInputEditorSnapshot,
        shadow: &TextInputShadow,
    ) {
        let shown = |range: Option<Utf16Range>| range.filter(|range| !range.is_empty());
        if editor.text == shadow.text
            && editor.selection == shadow.selection
            && shown(editor.composing) == shown(shadow.composing)
        {
            self.edits.clear();
            self.text.clone_from(&editor.text);
            return;
        }
        // Toda publicación anterior a este `ack` ya no la aplica Java: sus
        // ediciones llegan juntas con esta revisión.
        self.edits.clear();
        self.text.clone_from(&shadow.text);
        self.local_revision = revision;
        self.floor = Revision::new(0);
        self.push_edit(revision, editor);
    }

    /// ¿Rust tiene algo que un comando emitido sobre `base` no vio?
    pub(crate) fn is_late(&self, base: Revision) -> bool {
        base < self.local_revision
    }

    /// Clasifica un comando emitido sobre `base`. `now` es el editor vigente y
    /// solo hace falta si el comando llega atrasado ([`Self::is_late`]).
    pub(crate) fn receive(
        &mut self,
        base: Revision,
        op: &TextInputOp,
        shadow: &TextInputShadow,
        now: Option<TextInputEditorSnapshot>,
    ) -> Incoming {
        if !self.is_late(base) {
            self.edits.clear();
            return Incoming::Current;
        }
        let writes = !matches!(
            op,
            TextInputOp::SetSelection { .. }
                | TextInputOp::SetComposingRegion { .. }
                | TextInputOp::FinishComposing
        );
        if matches!(op, TextInputOp::PerformEditorAction { .. }) {
            return Incoming::Current;
        }
        if base < self.floor {
            return if writes {
                Incoming::Unknown
            } else {
                Incoming::Superseded
            };
        }
        if matches!(op, TextInputOp::SetSelection { .. }) {
            return Incoming::Superseded;
        }
        while let Some((revision, edit)) = self.edits.front()
            && *revision <= base
        {
            edit.apply(&mut self.java);
            self.edits.pop_front();
        }
        let Some(now) = now else {
            return Incoming::Unknown;
        };
        // La app pudo editar el estado sin publicarlo todavía.
        self.push_edit(Revision::new(u64::MAX), &now);

        let java = if self.edits.is_empty() {
            &self.text
        } else {
            &self.java
        };
        let caret = byte_at(&shadow.text, shadow.selection.caret);
        let mut ime = Splice::between(java, &shadow.text, caret);
        let mut mark = shadow
            .composing
            .filter(|range| !range.is_empty())
            .map(|range| {
                (
                    byte_at(&shadow.text, range.start),
                    byte_at(&shadow.text, range.end),
                )
            });
        for (_, local) in &self.edits {
            let local = match ime.take() {
                Some(edit) => {
                    let (edit, local) = transform(&edit, local);
                    ime = edit;
                    local
                }
                None => local.clone(),
            };
            mark = mark
                .filter(|(from, to)| local.end <= *from || local.start >= *to)
                .map(|(from, to)| (local.map(from, true), local.map(to, false)));
        }
        if !writes && mark.is_none() && shadow.composing.is_some() {
            // La palabra que marcaba ya no está entera.
            return Incoming::Superseded;
        }

        let mut text = now.text.clone();
        let (anchor, caret) = (now.selection.anchor, now.selection.caret);
        let mut ends = [byte_at(&text, anchor), byte_at(&text, caret)];
        if let Some(edit) = &ime {
            // Un cursor avanza con lo que se escribe en él; una selección no
            // crece por los bordes.
            ends = [
                edit.map(ends[0], ends[0] <= ends[1]),
                edit.map(ends[1], ends[1] <= ends[0]),
            ];
            edit.apply(&mut text);
        }
        let units = |byte: usize| utf16_units(&text[..byte]);
        let selection = Utf16Selection::new(units(ends[0]), units(ends[1]));
        let composing = mark.map(|(from, to)| Utf16Range::new(units(from), units(to)));
        Incoming::Rebased(RebasedEdit {
            target: TextInputShadow {
                text,
                selection,
                composing,
            },
            edit: ime,
        })
    }
}

/// Reescribe un `commitText` como si el IME lo hubiera emitido ahora: para el
/// Enter, que es una acción sobre el cursor vigente y no texto con un lugar.
pub(crate) fn replayed_commit(now: &TextInputEditorSnapshot, text: &str) -> TextInputShadow {
    let selection = now.selection;
    let (start, end) = now.composing.map_or(
        (
            selection.anchor.min(selection.caret),
            selection.anchor.max(selection.caret),
        ),
        |range| (range.start, range.end),
    );
    let mut result = now.text.clone();
    result.replace_range(byte_at(&now.text, start)..byte_at(&now.text, end), text);
    let caret = start.saturating_add(utf16_units(text));
    TextInputShadow {
        text: result,
        selection: Utf16Selection::new(caret, caret),
        composing: None,
    }
}

/// Revisión base de cada comando encolado en la mailbox.
///
/// Va aparte del evento para no cambiar [`crate::text_input::TextInputEvent`],
/// que es público. La mailbox puede fusionar comandos: al sacar uno se
/// descartan las bases anteriores.
#[derive(Debug, Default)]
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) struct BaseRevisions(VecDeque<(u64, Revision)>);

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
impl BaseRevisions {
    pub(crate) fn note(&mut self, seq: u64, base: Revision) {
        self.0.push_back((seq, base));
    }

    pub(crate) fn take(&mut self, seq: u64) -> Option<Revision> {
        while let Some((noted, base)) = self.0.pop_front() {
            if noted == seq {
                return Some(base);
            }
            if noted > seq {
                self.0.push_front((noted, base));
                return None;
            }
        }
        None
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn splice(start: usize, end: usize, insert: &str) -> Splice {
        Splice {
            start,
            end,
            insert: insert.to_owned(),
        }
    }

    fn run(text: &str, edits: &[&Splice]) -> String {
        let mut text = text.to_owned();
        for edit in edits {
            edit.apply(&mut text);
        }
        text
    }

    #[test]
    fn la_diferencia_usa_el_cursor_para_desambiguar() {
        let at = |from, to: &str, caret| Splice::between(from, to, caret).expect("distintos");
        assert_eq!(at("aaa", "aaaa", 1), splice(0, 0, "a"));
        assert_eq!(at("aaa", "aaaa", 4), splice(3, 3, "a"));
        assert_eq!(at("aaa", "aa", 1), splice(1, 2, ""));
        assert_eq!(at("hla", "hola", 4), splice(1, 3, "ola"));
        assert_eq!(at("año 🙂", "año 🎉🙂", 9), splice(5, 5, "🎉"));
        assert_eq!(Splice::between("igual", "igual", 0), None);
    }

    #[test]
    fn la_transformacion_converge_en_cualquier_orden() {
        // Todas las parejas de ediciones sobre un texto corto.
        let text = "abcd";
        let mut all = Vec::new();
        for start in 0..=4 {
            for end in start..=4 {
                all.extend(["", "X", "YZ"].map(|insert| splice(start, end, insert)));
            }
        }
        for ime in &all {
            for local in &all {
                let (ime_after, local_after) = transform(ime, local);
                let by_local: Vec<_> = std::iter::once(local).chain(&ime_after).collect();
                let result = run(text, &by_local);
                assert_eq!(
                    result,
                    run(text, &[ime, &local_after]),
                    "{ime:?} y {local:?}"
                );
                assert!(result.contains(&local.insert), "lo local siempre queda");
                assert!(
                    ime_after.is_none() || result.contains(&ime.insert),
                    "lo del IME queda: {ime:?} y {local:?} dan {result:?}"
                );
                assert!(ime_after.is_some() || !ime.is_insertion());
            }
        }
    }

    #[test]
    fn un_indice_se_mueve_con_la_edicion() {
        let insertion = splice(2, 2, "XY");
        assert_eq!(insertion.map(1, true), 1);
        assert_eq!(insertion.map(2, true), 4);
        assert_eq!(insertion.map(2, false), 2);
        assert_eq!(insertion.map(3, false), 5);
        let replacement = splice(1, 3, "XYZ");
        assert_eq!(
            replacement.map(1, true),
            1,
            "el borde izquierdo no se mueve"
        );
        assert_eq!(replacement.map(3, false), 4);
    }

    #[test]
    fn las_bases_siguen_a_la_mailbox() {
        let mut bases = BaseRevisions::default();
        for seq in 1..=4 {
            bases.note(seq, Revision::new(seq * 10));
        }
        // La mailbox fusionó 1 y 2 en 2.
        assert_eq!(bases.take(2), Some(Revision::new(20)));
        assert_eq!(bases.take(2), None);
        assert_eq!(bases.take(3), Some(Revision::new(30)));
        bases.clear();
        assert_eq!(bases.take(4), None);
    }

    #[test]
    fn un_enter_atrasado_actua_en_el_cursor_vigente() {
        let state = TextEditState::with_text("ab🙂cd");
        let mut now = crate::text_input::editor_snapshot_from_edit(
            &state,
            crate::text_input::TextInputKind::MultiLine,
            crate::text_input::KeyboardType::Text,
            crate::text_input::TextInputAction::None,
            None,
        )
        .expect("válido");
        now.selection = Utf16Selection::new(4, 2);
        let shadow = replayed_commit(&now, "\n");
        assert_eq!(shadow.text, "ab\ncd");
        assert_eq!(shadow.selection, Utf16Selection::new(3, 3));
    }
}
