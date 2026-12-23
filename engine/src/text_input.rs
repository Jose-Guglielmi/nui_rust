//! Protocolo neutral de entrada de texto para el `InputConnection` Android,
//! sin JNI, sin `winit` y sin estado de plataforma.
//!
//! Este módulo define tipos, helpers puros, una mailbox acotada y la
//! reconciliación neutral `op`/`shadow` para `TextEditState`
//! (`apply_text_input_op`). No implementa el adaptador Java/JNI; los widgets
//! consumidores de esa fundación aún no están integrados. Está integrado por
//! [`crate::tree::WidgetTree`] y exportado por `engine`; el registro
//! ([`TextInputRegistration`]) se instala por árbol y no extiende
//! [`crate::config::EngineConfig`] ni `ImeEvent`.
//!
//! # Arquitectura
//!
//! * **Snapshot completo**: [`TextInputEditorSnapshot`] describe el editor
//!   entero (texto de PRESENTACIÓN, selección, composición, tipo, acción y
//!   rect opcional del cursor). El adaptador nunca reconstruye el estado a
//!   partir de deltas.
//! * **Cursor**: [`TextInputEditorSnapshot::cursor_rect`] usa px LÓGICOS DE
//!   VENTANA con origen en el contenido de la ventana; `None` significa que no
//!   hay cursor/IME materializado, no un rect en cero.
//! * **Shadow completo por operación**: cada [`TextInputOp`] viaja dentro de
//!   un [`TextInputEvent::Command`] con un [`TextInputShadow`] que representa
//!   el texto/selección/composición RESULTANTES de aplicarla. Una operación
//!   perdida o coalescida no obliga a reconstruir el estado desde el delta.
//! * **Sesiones, secuencia, revisión y ack**: [`SessionId`] separa conexiones
//!   de editores y es **monótono**, asignado por el registrador de sesiones
//!   (no aleatorio); `seq` ordena comandos; [`Revision`] ordena snapshots; y
//!   `ack_seq` indica hasta qué comando ha aplicado el lado Rust. Un snapshot
//!   o comando con sesión/ack/revisión vieja se descarta de forma explícita
//!   ([`Disposition::StaleSession`] / [`TextInputSnapshot::is_stale_against`]).
//! * **Java es la fuente de verdad de selección/composición**: el adaptador
//!   llamará a `BaseInputConnection.super` y, tras la operación, leerá de
//!   `super` la selección y la región de composición resultantes para armar el
//!   shadow. NO se calcula `newCursorPosition` a mano.
//! * **Índices UTF-16**: todos los rangos del protocolo son offsets UTF-16
//!   (`u32`) dentro de un `String` Rust (UTF-8). Un offset en medio de un par
//!   sustituto se rechaza; nunca se desplaza en silencio.
//! * **Selección**: [`Utf16Selection`] conserva `anchor`/`caret` para la
//!   selección CONFIRMADA (dirección incluida). Dentro del preedit, el cursor
//!   del IME es un rango ORDENADO y se usa como fuente de verdad; una selección
//!   inversa estrictamente interior no es representable y exige reseed, salvo
//!   que la composición solo marque texto ya confirmado (`setComposingRegion`):
//!   ahí manda la selección confirmada, con su dirección.
//!
//! # Direcciones
//!
//! * Rust → Java: [`TextInputUpdate`] / [`TextInputSnapshot`]. `Begin` es SOLO
//!   session start y va seguido del `Snapshot` seed; después solo se envían
//!   `Snapshot` por cambio. `End` es SOLO session end.
//! * Java → Rust: [`TextInputEvent`] encolados en [`TextInputMailbox`].
//!
//! # Divergencias deliberadas respecto al borrador
//!
//! * [`TextInputOp::SetComposingRegion`] lleva `range`: sin él la operación no
//!   es representable.
//! * [`TextInputOp::SetSelection`] lleva `selection`: sin ella no se puede
//!   aplicar el `setSelection(start, end)` de Java.
//! * [`TextInputEvent::EndSession`] lleva `session`: sin sesión, un fin de
//!   sesión viejo podría cerrar la sesión actual.
//!
//! # Límites
//!
//! * Cualquier texto de payload está limitado a [`MAX_TEXT_BYTES`] (4 MiB).
//! * La mailbox tiene un presupuesto de ENTRADAS y de BYTES; al desbordarse
//!   vacía la cola y pasa a [`TextInputMailboxState::SessionInvalidated`]. No
//!   promete entrega sin pérdidas: el error es visible y exige un reseed
//!   explícito; no se inventa un estado de resync aquí.

use crate::text::TextRect;
use crate::text_edit::{TextEditState, grapheme_range_in_text};
use crate::tree::WidgetTree;
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::ops::Range;

/// Versión del protocolo. El adaptador Java debe rechazar una versión distinta.
///
/// v2 añade el `keyboard` (tipo de teclado) a `Begin`/`Apply`: ambos métodos
/// reciben un `int` extra al final de la firma JNI.
pub const PROTOCOL_VERSION: u32 = 2;

/// Tamaño máximo en bytes UTF-8 de cualquier texto de payload (4 MiB).
///
/// Los helpers de conversión y la mailbox rechazan textos que lo superen; no
/// hay truncado silencioso.
pub const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Nº máximo de eventos que guarda una mailbox por defecto.
pub const DEFAULT_MAILBOX_CAPACITY: usize = 32;

/// Presupuesto total de bytes de una mailbox por defecto (16 MiB).
///
/// Es mayor que [`MAX_TEXT_BYTES`] para que un comando con shadow máximo y un
/// payload máximo quepan juntos sin duplicar copias internas.
pub const DEFAULT_MAILBOX_BYTE_BUDGET: usize = 16 * 1024 * 1024;

/// Coste fijo en bytes que la mailbox cuenta por evento (metadatos y variantes).
///
/// Se suma a los bytes UTF-8 de los `String` del evento. El contador
/// [`TextInputMailbox::bytes`] lo incluye.
pub const MAILBOX_EVENT_OVERHEAD_BYTES: usize = 64;

/// Identificador de una conexión de edición (un `InputConnection` lógico).
///
/// Es **monótono**: lo asigna el registrador de sesiones, no se elige al azar.
/// La mailbox usa el high-water de IDs cerrados/invalidados para rechazar
/// callbacks tardíos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(u64);

impl SessionId {
    /// Construye un identificador de sesión.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Valor entero de la sesión.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Revisión monótona de snapshots de una misma sesión.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Revision(u64);

impl Revision {
    /// Construye una revisión.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Valor entero de la revisión.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Rango ORDENADO de offsets UTF-16 `[start, end)`.
///
/// Se usa para la región de composición. La selección NO usa este tipo: ver
/// [`Utf16Selection`]. `start > end` es inválido; los helpers de validación lo
/// rechazan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Utf16Range {
    /// Offset UTF-16 inicial (inclusive).
    pub start: u32,
    /// Offset UTF-16 final (exclusive).
    pub end: u32,
}

impl Utf16Range {
    /// Construye un rango. No valida ni reordena; la validación es explícita.
    #[must_use]
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// Longitud en unidades UTF-16, saturada a `0` si `start > end`.
    ///
    /// Los campos son públicos: un rango invertido es representable y este
    /// método NO panickea (`saturating_sub`). Aun así, un rango invertido no
    /// es válido para el protocolo: valida con [`validate_utf16_range`] antes
    /// de usarlo.
    #[must_use]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// ¿El rango está vacío o invertido?
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.end <= self.start
    }

    /// ¿`offset` cae en `[start, end]` (extremos incluidos)?
    #[must_use]
    pub const fn contains(self, offset: u32) -> bool {
        self.start <= offset && offset <= self.end
    }
}

/// Selección UTF-16 que conserva la dirección: `anchor` y `caret` separados.
///
/// `anchor > caret` es una selección inversa. `InputConnection` puede devolver
/// `selStart`/`selEnd` invertidos; el adaptador debe copiarlos tal cual, no
/// ordenarlos. Usa [`Utf16Selection::ordered`] solo para operaciones de rango.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Utf16Selection {
    /// Extremo fijo de la selección (UTF-16).
    pub anchor: u32,
    /// Extremo móvil / cursor (UTF-16).
    pub caret: u32,
}

impl Utf16Selection {
    /// Construye una selección sin reordenar ni validar.
    #[must_use]
    pub const fn new(anchor: u32, caret: u32) -> Self {
        Self { anchor, caret }
    }

    /// ¿El ancla y el caret coinciden?
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.anchor == self.caret
    }

    /// ¿La selección va hacia atrás (`anchor > caret`)?
    #[must_use]
    pub const fn is_reverse(self) -> bool {
        self.anchor > self.caret
    }

    /// Inicio ordenado de la selección.
    #[must_use]
    pub const fn start(self) -> u32 {
        if self.anchor <= self.caret {
            self.anchor
        } else {
            self.caret
        }
    }

    /// Fin ordenado de la selección.
    #[must_use]
    pub const fn end(self) -> u32 {
        if self.anchor >= self.caret {
            self.anchor
        } else {
            self.caret
        }
    }

    /// Rango ordenado `[start, end)`; úsalo solo cuando la dirección no importe.
    #[must_use]
    pub const fn ordered(self) -> Utf16Range {
        Utf16Range::new(self.start(), self.end())
    }
}

/// Tipo de editor de texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextInputKind {
    /// Editor de una sola línea.
    #[default]
    SingleLine,
    /// Editor multilínea.
    MultiLine,
}

/// Tipo de teclado solicitado para un campo de texto.
///
/// Es independiente de [`TextInputKind`]: un campo `SingleLine` puede pedir
/// teclado numérico, email, etc. `TextArea` usa siempre [`KeyboardType::Text`].
/// Los valores del protocolo Java se asignan de forma explícita (no por
/// ordinal) en el puente `android_ime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum KeyboardType {
    /// Teclado de texto normal.
    #[default]
    Text,
    /// Teclado numérico sin decimales.
    Number,
    /// Teclado numérico con separador decimal y signo.
    Decimal,
    /// Teclado de teléfono.
    Phone,
    /// Teclado de dirección de email.
    Email,
    /// Teclado de URL.
    Url,
}

/// Filtro de entrada aplicado al texto confirmado de un campo.
///
/// El filtro se aplica a TODA inserción de texto: teclas, commit IME, pegado y
/// reemplazo de la selección. Regla de rechazo: se descarta **cada carácter
/// inválido** de la inserción y se conserva el resto; si no queda ninguno, la
/// inserción es un no-op. Así `"1a2"` bajo [`InputFilter::Digits`] inserta
/// `"12"`. El pegado o el commit nunca se rechazan enteros por contener un
/// carácter inválido.
///
/// El texto del preedit IME puede mostrarse sin filtrar (es presentación
/// transitoria); el filtro se garantiza en el commit final y en toda mutación
/// del texto confirmado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum InputFilter {
    /// Sin filtro: se acepta cualquier texto.
    #[default]
    None,
    /// Solo dígitos ASCII `0-9`.
    Digits,
    /// Dígitos ASCII, un único separador decimal (`.` o `,`) y un `-`
    /// opcional exclusivamente al inicio.
    Decimal,
}

impl InputFilter {
    /// Filtra `inserted` como si se insertara en `prestate` reemplazando el
    /// rango de chars `replace` (se ordena y clampa).
    ///
    /// Devuelve el subconjunto aceptado de `inserted`. Los índices son chars,
    /// igual que [`TextEditState`](crate::text_edit::TextEditState).
    #[must_use]
    pub(crate) fn filter_insertion(
        self,
        prestate: &str,
        replace: (usize, usize),
        inserted: &str,
    ) -> String {
        match self {
            Self::None => inserted.to_owned(),
            Self::Digits => inserted
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>(),
            Self::Decimal => {
                let chars: Vec<char> = prestate.chars().collect();
                let (first, last) = if replace.0 <= replace.1 {
                    (replace.0, replace.1)
                } else {
                    (replace.1, replace.0)
                };
                let first = first.min(chars.len());
                let last = last.min(chars.len()).max(first);
                let prefix: String = chars[..first].iter().collect();
                let suffix: String = chars[last..].iter().collect();
                let mut accepted = String::new();
                for candidate in inserted.chars() {
                    let maximum = format!("{prefix}{accepted}{candidate}{suffix}");
                    let keep = match candidate {
                        '0'..='9' => true,
                        '-' => {
                            maximum.starts_with('-')
                                && maximum.chars().filter(|&c| c == '-').count() == 1
                        }
                        '.' | ',' => maximum.chars().filter(|&c| c == '.' || c == ',').count() <= 1,
                        _ => false,
                    };
                    if keep {
                        accepted.push(candidate);
                    }
                }
                accepted
            }
        }
    }

    /// Filtra un texto completo como si se insertara en un campo vacío.
    #[must_use]
    pub(crate) fn filter_text(self, text: &str) -> String {
        self.filter_insertion("", (0, 0), text)
    }
}

/// Acción de editor (`IME_ACTION_*` de Android) expuesta sin JNI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextInputAction {
    /// Sin acción asociada (`IME_ACTION_NONE`).
    #[default]
    None,
    /// Hecho / finalizar (`IME_ACTION_DONE`).
    Done,
    /// Siguiente campo (`IME_ACTION_NEXT`).
    Next,
    /// Ir / abrir (`IME_ACTION_GO`).
    Go,
    /// Buscar (`IME_ACTION_SEARCH`).
    Search,
    /// Enviar (`IME_ACTION_SEND`).
    Send,
}

/// Snapshot del editor que consume el adaptador Java.
///
/// # Texto de PRESENTACIÓN
///
/// [`TextInputEditorSnapshot::text`] ya incluye el preedit de composición. Los
/// offsets de `selection` y `composing` indexan ESE texto en unidades UTF-16.
/// No se envía un texto confirmado separado: el adaptador pinta exactamente
/// este snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct TextInputEditorSnapshot {
    /// Texto de presentación (confirmado + preedit) en UTF-8.
    pub text: String,
    /// Selección en offsets UTF-16 sobre `text`.
    ///
    /// Con preedit y cursor del IME, se toma de
    /// `CompositionPresentation::cursor()` (rango ordenado). Sin cursor, usa la
    /// selección confirmada `anchor/caret` mapeada a presentación, conservando
    /// su dirección.
    pub selection: Utf16Selection,
    /// Región de composición en offsets UTF-16 sobre `text`, si hay preedit.
    pub composing: Option<Utf16Range>,
    /// Tipo de editor.
    pub kind: TextInputKind,
    /// Tipo de teclado solicitado (independiente de `kind`).
    pub keyboard: KeyboardType,
    /// Acción de editor.
    pub action: TextInputAction,
    /// Rect del cursor en **px LÓGICOS DE VENTANA**, o `None` si no hay
    /// cursor/IME materializado.
    ///
    /// Origen arriba-izquierda del CONTENIDO de la ventana (el mismo espacio
    /// lógico que usa el hit-test ya escalado), NO relativo al widget ni al
    /// layout de texto. Se reutiliza [`TextRect`] solo por sus campos `f32`;
    /// el adaptador JNI no debe reinterpretar el origen. La ausencia de cursor
    /// se representa con `None`, nunca con un rect de ceros.
    pub cursor_rect: Option<TextRect>,
}

/// Snapshot completo con sesión, revisión y ack.
#[derive(Debug, Clone, PartialEq)]
pub struct TextInputSnapshot {
    /// Versión del protocolo; debe ser [`PROTOCOL_VERSION`].
    pub protocol: u32,
    /// Sesión a la que pertenece el snapshot.
    pub session: SessionId,
    /// Revisión monótona del snapshot dentro de la sesión.
    pub revision: Revision,
    /// Último `seq` de comando aplicado por el lado Rust.
    pub ack_seq: u64,
    /// Editor completo.
    pub editor: TextInputEditorSnapshot,
}

impl TextInputSnapshot {
    /// ¿La versión del protocolo es la de este crate?
    #[must_use]
    pub fn is_protocol_compatible(&self) -> bool {
        self.protocol == PROTOCOL_VERSION
    }

    /// ¿El snapshot es viejo para un reseed de la misma sesión?
    ///
    /// Es viejo si su `ack_seq` o su `revision` retroceden respecto a los
    /// últimos observados. Un snapshot viejo NO debe aplicarse: recalcular el
    /// shadow desde él pisaría comandos ya confirmados.
    ///
    /// `last_ack_seq` debe proceder de un ack ya comprobado con
    /// [`normalize_ack`]/[`TextInputSnapshot::validate_ack`]. Si el ack venía
    /// por delante de lo enviado, `normalize_ack` devuelve `None` y este
    /// snapshot debe rechazarse antes de comparar.
    #[must_use]
    pub fn is_stale_against(&self, last_ack_seq: u64, last_revision: Revision) -> bool {
        self.ack_seq < last_ack_seq || self.revision < last_revision
    }

    /// ¿El `ack_seq` del snapshot es válido contra el último `seq` enviado?
    ///
    /// Falso si el ack está por delante de lo emitido. No aplica clamp.
    #[must_use]
    pub fn validate_ack(&self, last_sent_seq: u64) -> bool {
        normalize_ack(self.ack_seq, last_sent_seq).is_some()
    }

    /// Valida protocolo y editor completo.
    ///
    /// Equivale a [`Self::is_protocol_compatible`] +
    /// [`validate_editor_snapshot`]. No panickea y no emite ni corrige nada.
    #[must_use]
    pub fn validate(&self) -> bool {
        self.is_protocol_compatible() && validate_editor_snapshot(&self.editor)
    }
}

/// Valida un snapshot de editor antes de emitirlo a Java.
///
/// Comprueba, sin panickear:
/// * texto dentro de [`MAX_TEXT_BYTES`];
/// * selección UTF-16 válida (se permite dirección inversa: `anchor`/`caret`
///   se conservan);
/// * región de composición UTF-16 válida, si existe;
/// * `cursor_rect`, si existe: `x/y/width/height` finitos y
///   `width >= 0`, `height >= 0`. `None` es legal.
///
/// `TextInputRegistration::snapshot` devuelve el valor del proveedor sin
/// validar; el emisor del core debe llamar a esta función (o a
/// [`TextInputSnapshot::validate`]) antes de entregarlo a Java.
#[must_use]
pub fn validate_editor_snapshot(snapshot: &TextInputEditorSnapshot) -> bool {
    if !text_within_limit(&snapshot.text) {
        return false;
    }
    if !validate_utf16_selection(&snapshot.text, snapshot.selection) {
        return false;
    }
    if let Some(composing) = snapshot.composing
        && !validate_utf16_range(&snapshot.text, composing)
    {
        return false;
    }
    if let Some(rect) = snapshot.cursor_rect
        && (!rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width < 0.0
            || rect.height < 0.0)
    {
        return false;
    }
    true
}

/// Shadow completo del editor después de una operación.
///
/// `text` es el texto completo resultante (UTF-8); `selection` y `composing`
/// son offsets UTF-16 sobre ese mismo texto. El adaptador lo construye leyendo
/// `BaseInputConnection.super` después de aplicar la operación.
///
/// # Petición vs resultado
///
/// Los campos de [`TextInputOp`] son la PETICIÓN de Java; este shadow es el
/// RESULTADO tras aplicarla al modelo. Pueden diferir legalmente por clamping o
/// normalización: `SetSelection`/`SetComposingRegion` pueden quedar clampados,
/// y `SetComposingText { text: "" }` puede limpiar la composición
/// (`composing: None`). La mailbox valida solo invariantes internas del shadow
/// y el límite del payload; el apply del registro edita primero el modelo y
/// después comparar este full shadow. `SetComposingRegion` se traduce a un
/// `set_composition` explícito en el modelo, no a una reconciliación implícita.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInputShadow {
    /// Texto completo resultante.
    pub text: String,
    /// Selección resultante, con dirección.
    pub selection: Utf16Selection,
    /// Región de composición resultante, si sigue habiendo preedit.
    pub composing: Option<Utf16Range>,
}

/// Operación de edición pedida por `InputConnection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputOp {
    /// Reemplaza el preedit actual por `text` (no es el texto completo).
    ///
    /// Es la PETICIÓN: si `text` es vacío, el resultado legal puede limpiar la
    /// composición y el shadow traer `composing: None`. Una selección interior
    /// resultante se representa con el cursor del preedit.
    SetComposingText {
        /// Nuevo texto de composición solicitado.
        text: String,
    },
    /// Marca una región de composición existente en el texto.
    ///
    /// Es la PETICIÓN; el shadow puede reflejar una región clampada. El
    /// payload debe venir ya clampado por Android en fronteras UTF-16 dentro
    /// del texto de presentación; offsets fuera de rango o dentro de un
    /// surrogate se rechazan con `ResyncRequired` (no se reclampa en el
    /// motor). El apply del registro usa `set_composition` explícito y ancla
    /// la rebanada confirmada como preedit para no cambiar la presentación ni
    /// duplicar el texto confirmado. Una región vacía con `shadow.composing =
    /// None` es un quitar-span válido (normalización de Android), no Resync.
    SetComposingRegion {
        /// Región solicitada en offsets UTF-16.
        range: Utf16Range,
    },
    /// Confirma `text` en el editor.
    CommitText {
        /// Texto confirmado por el IME.
        text: String,
    },
    /// Termina la composición conservando el texto.
    ///
    /// Si hay preedit, se materializa UNA vez por el commit existente antes de
    /// quitar el span. Con preedit vacío y rango explícito, un rango no
    /// colapsado se borra una vez (no se restaura con `clear_preedit`); en
    /// composición legacy vacía se compara commit vacío vs clear contra el
    /// shadow. El cierre de conexión (`kind 9`) debe seguir esta misma
    /// política.
    FinishComposing,
    /// Borra unidades antes y después de la selección.
    ///
    /// Si el shadow mantiene composición, el borrado recorta el preedit y/o
    /// remapea la parte confirmada fuera del span, conservando la composición;
    /// los rangos que cruzan la frontera actualizan AMBAS partes. Si el shadow
    /// suelta el span, materializa el preedit normalizado antes de borrar
    /// (nunca acepta una pérdida silenciosa de su texto).
    DeleteSurrounding {
        /// Unidades a borrar antes del inicio ordenado de la selección.
        before: u32,
        /// Unidades a borrar después del fin ordenado de la selección.
        after: u32,
        /// `true` = los contadores son code points; `false` = unidades UTF-16.
        code_points: bool,
    },
    /// Fija la selección resultante.
    ///
    /// Es la PETICIÓN; el shadow puede reflejar una selección clampada.
    /// Una selección estrictamente interior al preedit se representa con el
    /// cursor del preedit; solo una mixta interior/exterior o inversa
    /// irreducible devuelve `ResyncRequired`.
    SetSelection {
        /// Selección solicitada en offsets UTF-16.
        selection: Utf16Selection,
    },
    /// Ejecuta una acción de editor.
    PerformEditorAction {
        /// Acción solicitada.
        action: TextInputAction,
    },
}

impl TextInputOp {
    /// ¿La operación es crítica y la mailbox nunca debe coalescer?
    ///
    /// Son críticas las que confirman texto, terminan composición, borran o
    /// disparan una acción. La política conservadora de coalescing solo
    /// permite `SetSelection` consecutivos; las operaciones de composición no
    /// se coalescen.
    #[must_use]
    pub fn is_critical(&self) -> bool {
        matches!(
            self,
            Self::CommitText { .. }
                | Self::FinishComposing
                | Self::DeleteSurrounding { .. }
                | Self::PerformEditorAction { .. }
        )
    }

    /// ¿Es una operación de estado que la mailbox puede coalescer?
    ///
    /// Política CONSERVADORA: solo `SetSelection` consecutivos de la misma
    /// sesión y misma variante. `SetComposingText`/`SetComposingRegion` NO se
    /// coalescen aunque sean state ops: el resultado de la segunda puede
    /// depender del preestado/preedit y de anclas de composición. La mailbox
    /// exige además `std::mem::discriminant` igual.
    #[must_use]
    pub fn is_coalescible_state(&self) -> bool {
        matches!(self, Self::SetSelection { .. })
    }

    /// ¿Es una operación SOLO de estado IME que puede convivir con un
    /// `pending_long_press` sin cerrarlo?
    ///
    /// Los consumidores (`TextField`/`TextArea`) usan este predicado como gate
    /// ANTES de desactivar la selección táctil: mientras el dedo sigue abajo y
    /// el `Ended` aún no abrió el menú, un `SetSelection` colapsado que el IME
    /// envía al materializarse el teclado no debe pisar la selección de palabra
    /// ni destruir tiradores/pending. La operación se IGNORA (no se aplica su
    /// shadow) y el consumidor reafirma el snapshot canónico Rust→Java.
    ///
    /// Clasificación conservadora:
    /// * `SetSelection`, `SetComposingRegion` y `FinishComposing` describen o
    ///   cierran estado IME.
    /// * `SetComposingText` solo con texto VACÍO.
    /// * `CommitText`, `DeleteSurrounding` y `SetComposingText` no vacío editan
    ///   contenido: NUNCA se ignoran.
    /// * `PerformEditorAction` NUNCA: `Done`/`Next`/`Go`/`Search`/`Send` son
    ///   acciones reales despachables fuera de esta fundación; ignorarlas con
    ///   el dedo aún abajo perdería el submit/next.
    ///
    /// `FinishComposing` puede materializar preedit al aplicarse; durante el
    /// pending este slice lo trata como cierre de estado (el snapshot canónico
    /// reafirmado conserva la presentación y el IME puede reenviar el cierre
    /// cuando el gesto haya terminado).
    #[must_use]
    pub(crate) fn is_ime_state_only_while_pending(&self) -> bool {
        match self {
            Self::SetSelection { .. } | Self::SetComposingRegion { .. } | Self::FinishComposing => {
                true
            }
            Self::SetComposingText { text } => text.is_empty(),
            Self::CommitText { .. } | Self::DeleteSurrounding { .. } => false,
            Self::PerformEditorAction { .. } => false,
        }
    }

    /// Bytes UTF-8 de texto propio de la operación (sin el shadow).
    fn text_len(&self) -> usize {
        match self {
            Self::SetComposingText { text } | Self::CommitText { text } => text.len(),
            _ => 0,
        }
    }
}

/// Resultado de aplicar una operación `InputConnection` al modelo puro.
///
/// `Applied` implica que el consumidor debe regenerar/emitir el snapshot
/// correctivo desde el estado ya mutado (puede diferir del shadow por
/// normalización o snap de grafema). `EditorAction` no muta texto y debe
/// despacharse fuera de esta fundación. `ResyncRequired` no dejó mutación
/// parcial.
// Consumers (TextField/TextArea) still pending integration; these crate APIs
// are the shared foundation and are exercised by tests.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApplyOutcome {
    /// Operación aplicada al modelo.
    Applied {
        /// Cambió el texto confirmado (no solo preedit/selección).
        text_changed: bool,
        /// Cambió preedit o rango de composición.
        composing_changed: bool,
        /// Hay que repintar (texto, composición o selección).
        repaint: bool,
    },
    /// Acción de editor tipada para que el consumidor la despache después.
    EditorAction(TextInputAction),
    /// Shadow/preestado incompatibles; el estado quedó intacto.
    ResyncRequired,
}

/// Construye el snapshot de presentación desde [`TextEditState`].
///
/// * `text` es el texto de PRESENTACIÓN con el preedit CRUDO.
/// * `selection` son offsets UTF-16 direccionales sobre ese texto (el modelo
///   conserva `anchor`/`caret`).
/// * `composing` es el rango UTF-16 del preedit en presentación, o `None`.
/// * No incluye texto confirmado separado ni reconcilia composición.
/// * `cursor_rect` es el rect opcional en px lógicos de ventana.
///
/// Devuelve `None` si el texto de presentación supera [`MAX_TEXT_BYTES`] o no
/// cabe en offsets UTF-16.
#[allow(dead_code)]
#[must_use]
pub(crate) fn editor_snapshot_from_edit(
    state: &TextEditState,
    kind: TextInputKind,
    keyboard: KeyboardType,
    action: TextInputAction,
    cursor_rect: Option<TextRect>,
) -> Option<TextInputEditorSnapshot> {
    let parts = presentation_parts(state)?;
    Some(TextInputEditorSnapshot {
        text: parts.text,
        selection: parts.selection,
        composing: parts.composing,
        kind,
        keyboard,
        action,
        cursor_rect,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PresentationParts {
    text: String,
    selection: Utf16Selection,
    composing: Option<Utf16Range>,
}

fn presentation_parts(state: &TextEditState) -> Option<PresentationParts> {
    if let Some(presentation) = state.composition_presentation() {
        let (preedit_start, preedit_end) = presentation.preedit_range();
        let text = presentation.text().to_string();
        let (anchor_presentation, caret_presentation) = match presentation.cursor() {
            // El cursor del IME es la fuente de verdad mientras hay preedit.
            // Es un rango ORDENADO (el preedit no conserva dirección).
            Some((start, end)) => (start, end),
            None => {
                let (anchor, caret) = state.anchored_selection();
                (
                    presentation.presentation_index(anchor),
                    presentation.presentation_index(caret),
                )
            }
        };
        Some(PresentationParts {
            selection: Utf16Selection::new(
                char_to_utf16(&text, anchor_presentation)?,
                char_to_utf16(&text, caret_presentation)?,
            ),
            composing: Some(Utf16Range::new(
                char_to_utf16(&text, preedit_start)?,
                char_to_utf16(&text, preedit_end)?,
            )),
            text,
        })
    } else {
        let text = state.text();
        let (anchor, caret) = state.anchored_selection();
        Some(PresentationParts {
            text: text.to_string(),
            selection: Utf16Selection::new(
                char_to_utf16(text, anchor)?,
                char_to_utf16(text, caret)?,
            ),
            composing: None,
        })
    }
}

/// Texto que se ve: el confirmado con la composición injertada.
pub(crate) fn presentation_text(state: &TextEditState) -> String {
    state
        .composition_presentation()
        .map_or_else(|| state.text().to_owned(), |view| view.text().to_owned())
}

fn shadow_invariants_valid(shadow: &TextInputShadow) -> bool {
    text_within_limit(&shadow.text)
        && validate_utf16_selection(&shadow.text, shadow.selection)
        && shadow
            .composing
            .is_none_or(|range| validate_utf16_range(&shadow.text, range))
}

fn strictly_inside(index: usize, start: usize, end: usize) -> bool {
    (start..end).contains(&index)
}

fn char_to_byte_offset(text: &str, char_index: usize) -> usize {
    if char_index == 0 {
        return 0;
    }
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

pub(crate) fn apply_selection_from_shadow(
    state: &mut TextEditState,
    shadow: &TextInputShadow,
) -> bool {
    let Some(parts) = presentation_parts(state) else {
        return false;
    };
    if parts.text != shadow.text {
        return false;
    }
    let Some(anchor) = utf16_to_char(&parts.text, shadow.selection.anchor) else {
        return false;
    };
    let Some(caret) = utf16_to_char(&parts.text, shadow.selection.caret) else {
        return false;
    };
    if let Some(presentation) = state.composition_presentation() {
        let (preedit_start, preedit_end) = presentation.preedit_range();
        let anchor_in = (preedit_start..=preedit_end).contains(&anchor);
        let caret_in = (preedit_start..=preedit_end).contains(&caret);
        let preedit_empty = state
            .preedit()
            .is_some_and(|preedit| preedit.text.is_empty());
        // Si la composición solo marca texto confirmado, presentación y
        // confirmado son el mismo texto: el caret del modelo es el que se ve,
        // con su dirección, también a medias entre la marca y el resto.
        let marking = state.composition_is_marking();
        if marking {
            state.set_selection(anchor, caret);
        }
        let inside = !preedit_empty && anchor_in && caret_in;
        if marking && (!inside || anchor > caret) {
            return state.set_preedit_cursor(None);
        }
        if inside {
            // El cursor de preedit es ordenado; una selección inversa dentro
            // de texto sin confirmar no es representable.
            if anchor > caret {
                return false;
            }
            let (start_byte, end_byte) = {
                let Some(preedit) = state.preedit() else {
                    return false;
                };
                (
                    char_to_byte_offset(&preedit.text, anchor - preedit_start),
                    char_to_byte_offset(&preedit.text, caret - preedit_start),
                )
            };
            return state.set_preedit_cursor(Some((start_byte, end_byte)));
        }
        // Un extremo estrictamente dentro y el otro fuera es mixto irreducible
        // con una sola representación (cursor de preedit o caret confirmado).
        if strictly_inside(anchor, preedit_start, preedit_end)
            || strictly_inside(caret, preedit_start, preedit_end)
        {
            return false;
        }
        let (confirmed_anchor, confirmed_caret) = (
            presentation.confirmed_index(anchor),
            presentation.confirmed_index(caret),
        );
        let had_preedit = state.preedit().is_some();
        if had_preedit && !state.set_preedit_cursor(None) {
            return false;
        }
        state.set_selection(confirmed_anchor, confirmed_caret);
        true
    } else {
        state.set_selection(anchor, caret);
        true
    }
}

fn map_presentation_range(
    state: &TextEditState,
    text: &str,
    range: Utf16Range,
) -> Option<(usize, usize)> {
    let start = utf16_to_char(text, range.start)?;
    let end = utf16_to_char(text, range.end)?;
    if start > end {
        return None;
    }
    if let Some(presentation) = state.composition_presentation() {
        let (preedit_start, preedit_end) = presentation.preedit_range();
        if strictly_inside(start, preedit_start, preedit_end)
            || strictly_inside(end, preedit_start, preedit_end)
        {
            return None;
        }
        Some((
            presentation.confirmed_index(start),
            presentation.confirmed_index(end),
        ))
    } else {
        Some((start, end))
    }
}

fn char_slice(text: &str, start: usize, end: usize) -> String {
    text.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

fn request_range_valid(text: &str, range: Utf16Range) -> bool {
    if range.start > range.end {
        return false;
    }
    let Some(len) = utf16_len(text) else {
        return false;
    };
    [range.start, range.end]
        .into_iter()
        .all(|offset| offset <= len && utf16_to_byte(text, offset).is_some())
}

fn presentation_char_ranges(
    text: &str,
    ranges: DeleteSurroundingRanges,
) -> Option<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    for range in [ranges.before, ranges.after].into_iter().flatten() {
        let start = utf16_to_char(text, range.start)?;
        let end = utf16_to_char(text, range.end)?;
        if start < end {
            out.push((start, end));
        }
    }
    Some(out)
}

fn merge_char_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable_by_key(|range| range.0);
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn expand_and_merge_ranges(
    state: &TextEditState,
    ranges: impl IntoIterator<Item = (usize, usize)>,
) -> Vec<(usize, usize)> {
    let expanded: Vec<(usize, usize)> = ranges
        .into_iter()
        .filter_map(|(start, end)| state.grapheme_range(start, end))
        .collect();
    merge_char_ranges(expanded)
}

struct NormalizedPreedit {
    text: String,
    floor: Vec<usize>,
    ceil: Vec<usize>,
}

fn normalize_preedit_with_map(text: &str, multiline: bool) -> NormalizedPreedit {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut floor = vec![0usize; len + 1];
    let mut ceil = vec![0usize; len + 1];
    let mut out_len = 0usize;
    let mut index = 0usize;
    while index < len {
        let out_start = out_len;
        if !multiline || chars[index] != '\r' {
            let c = if !multiline && (chars[index] == '\n' || chars[index] == '\r') {
                ' '
            } else {
                chars[index]
            };
            out.push(c);
            out_len += 1;
            floor[index] = out_start;
            ceil[index] = out_start;
            floor[index + 1] = out_len;
            ceil[index + 1] = out_len;
            index += 1;
        } else {
            let mut end = index + 1;
            if end < len && chars[end] == '\n' {
                end += 1;
            }
            out.push('\n');
            out_len += 1;
            floor[index] = out_start;
            ceil[index] = out_start;
            for value in floor.iter_mut().take(end).skip(index + 1) {
                *value = out_start;
            }
            for value in ceil.iter_mut().take(end).skip(index + 1) {
                *value = out_len;
            }
            floor[end] = out_len;
            ceil[end] = out_len;
            index = end;
        }
    }
    NormalizedPreedit {
        text: out,
        floor,
        ceil,
    }
}

fn map_char_index_through_ranges(index: usize, ranges: &[(usize, usize)]) -> Option<usize> {
    let mut removed = 0usize;
    for &(start, end) in ranges {
        if index <= start {
            return Some(index.saturating_sub(removed));
        }
        if index < end {
            return None;
        }
        removed = removed.saturating_add(end - start);
    }
    Some(index.saturating_sub(removed))
}

fn map_result_index_to_prestate(
    result_char: usize,
    raw_ranges: &[(usize, usize)],
) -> Option<usize> {
    let mut removed = 0usize;
    for &(start, end) in raw_ranges {
        let result_start = start.saturating_sub(removed);
        let result_end = end.saturating_sub(removed);
        if result_char <= result_start {
            return Some(result_char.saturating_add(removed));
        }
        if result_char < result_end {
            return None;
        }
        removed = removed.saturating_add(end - start);
    }
    Some(result_char.saturating_add(removed))
}

fn map_prestate_index_to_materialized(
    index: usize,
    preedit_start: usize,
    preedit_end: usize,
    replaced_start: usize,
    normalized: &NormalizedPreedit,
    target_len: usize,
) -> Option<usize> {
    let normalized_len = normalized.text.chars().count();
    let mapped = if index <= preedit_start {
        index
    } else if index >= preedit_end {
        replaced_start + normalized_len + (index - preedit_end)
    } else {
        let relative = index - preedit_start;
        if normalized.floor[relative] != normalized.ceil[relative] {
            return None;
        }
        replaced_start + normalized.floor[relative]
    };
    (mapped <= target_len).then_some(mapped)
}

fn map_committed_selection(
    raw_text: &str,
    selection: Utf16Selection,
    insert_start: usize,
    raw_insert_len: usize,
    normalized: &NormalizedPreedit,
    target_text: &str,
) -> Option<(usize, usize)> {
    let normalized_len = normalized.text.chars().count();
    let target_len = target_text.chars().count();
    let raw_insert_end = insert_start.saturating_add(raw_insert_len);
    let map = |offset: u32| -> Option<usize> {
        let index = utf16_to_char(raw_text, offset)?;
        let mapped = if index <= insert_start {
            index
        } else if index < raw_insert_end {
            let relative = index - insert_start;
            if normalized.floor[relative] != normalized.ceil[relative] {
                return None;
            }
            insert_start + normalized.floor[relative]
        } else {
            insert_start + normalized_len + (index - raw_insert_end)
        };
        (mapped <= target_len).then_some(mapped)
    };
    Some((map(selection.anchor)?, map(selection.caret)?))
}

fn map_materialized_selection(
    raw_text: &str,
    selection: Utf16Selection,
    preedit_start: usize,
    preedit_end: usize,
    replaced_start: usize,
    normalized: &NormalizedPreedit,
    target_text: &str,
) -> Option<(usize, usize)> {
    let target_len = target_text.chars().count();
    let map = |offset: u32| -> Option<usize> {
        let index = utf16_to_char(raw_text, offset)?;
        map_prestate_index_to_materialized(
            index,
            preedit_start,
            preedit_end,
            replaced_start,
            normalized,
            target_len,
        )
    };
    Some((map(selection.anchor)?, map(selection.caret)?))
}

fn remove_char_ranges(text: &str, ranges: &[(usize, usize)]) -> String {
    let mut out = String::new();
    let mut cursor = 0;
    for &(start, end) in ranges {
        out.extend(text.chars().skip(cursor).take(start.saturating_sub(cursor)));
        cursor = end;
    }
    out.extend(text.chars().skip(cursor));
    out
}

fn text_and_composing_match(state: &TextEditState, shadow: &TextInputShadow) -> bool {
    presentation_parts(state)
        .is_some_and(|parts| parts.text == shadow.text && parts.composing == shadow.composing)
}

fn normalization_corrected(state: &TextEditState, shadow: &TextInputShadow) -> bool {
    if shadow.composing.is_some()
        || state.preedit().is_some()
        || state.composition_range().is_some()
        || shadow.text.as_str() == state.text()
    {
        return false;
    }
    let normalized = state.normalize_text_for_mode(&shadow.text);
    normalized.as_str() == state.text()
}

fn raw_preedit_range_after_delete(
    shadow_text: &str,
    preedit_start: usize,
    raw_preedit_chars: usize,
    presentation_ranges: &[(usize, usize)],
) -> Option<Utf16Range> {
    let mut deleted_before = 0usize;
    for &(start, end) in presentation_ranges {
        let overlap_start = start.min(preedit_start);
        let overlap_end = end.min(preedit_start);
        if overlap_start < overlap_end {
            deleted_before = deleted_before.saturating_add(overlap_end - overlap_start);
        }
    }
    let start = preedit_start.saturating_sub(deleted_before);
    let end = start.saturating_add(raw_preedit_chars);
    Some(Utf16Range::new(
        char_to_utf16(shadow_text, start)?,
        char_to_utf16(shadow_text, end)?,
    ))
}

fn raw_text_after_delete(pre_text: &str, ranges: DeleteSurroundingRanges) -> Option<String> {
    let mut byte_ranges = Vec::new();
    for range in [ranges.before, ranges.after].into_iter().flatten() {
        byte_ranges.push(utf16_range_to_bytes(pre_text, range)?);
    }
    byte_ranges.sort_unstable_by_key(|range| Reverse(range.start));
    let mut text = pre_text.to_string();
    for range in byte_ranges {
        text.replace_range(range, "");
    }
    Some(text)
}

pub(crate) fn applied_outcome(before: &TextEditState, after: &TextEditState) -> ApplyOutcome {
    let text_changed = before.text() != after.text();
    let composing_changed = before.preedit() != after.preedit()
        || before.composition_range() != after.composition_range();
    let selection_changed = before.anchored_selection() != after.anchored_selection();
    ApplyOutcome::Applied {
        text_changed,
        composing_changed,
        repaint: text_changed || composing_changed || selection_changed,
    }
}

/// Aplica una operación `InputConnection` de forma transaccional sobre
/// [`TextEditState`].
///
/// La operación es la PETICIÓN de Java y `shadow` el RESULTADO de
/// `BaseInputConnection.super`. El modelo se edita primero y luego se valida
/// contra el shadow; si no es representable, devuelve
/// [`ApplyOutcome::ResyncRequired`] sin publicar la working copy.
///
/// Diferencias esperadas de normalización de saltos o snap de grafema se
/// aceptan como `Applied` correctivo; una divergencia arbitraria es
/// `ResyncRequired`. `SetComposingRegion` ancla la rebanada confirmada como
/// preedit para no cambiar la presentación; si un preedit previo en otra región
/// no puede representarse fielmente, devuelve `ResyncRequired`.
/// `PerformEditorAction` devuelve [`ApplyOutcome::EditorAction`] sin mutar
/// estado. No usa `ack` como autorización ni toca árbol/callbacks.
#[allow(dead_code)]
pub(crate) fn apply_text_input_op(
    state: &mut TextEditState,
    op: &TextInputOp,
    shadow: &TextInputShadow,
) -> ApplyOutcome {
    if let TextInputOp::PerformEditorAction { action } = op {
        return ApplyOutcome::EditorAction(*action);
    }
    if !shadow_invariants_valid(shadow) || !op_text_within_limit(op) {
        return ApplyOutcome::ResyncRequired;
    }

    // SetSelection no toca texto/composición: se valida y aplica sin clonar el
    // texto. El resto de operaciones usa una working copy transaccional.
    if let TextInputOp::SetSelection { .. } = op {
        let Some(parts) = presentation_parts(state) else {
            return ApplyOutcome::ResyncRequired;
        };
        if parts.text != shadow.text || parts.composing != shadow.composing {
            return ApplyOutcome::ResyncRequired;
        }
        let before = parts.selection;
        if !apply_selection_from_shadow(state, shadow) {
            return ApplyOutcome::ResyncRequired;
        }
        let after = presentation_parts(state).map_or(before, |parts| parts.selection);
        return ApplyOutcome::Applied {
            text_changed: false,
            composing_changed: false,
            repaint: before != after,
        };
    }

    let mut working = state.duplicate();
    match op {
        TextInputOp::SetSelection { .. } => unreachable!(),
        TextInputOp::SetComposingRegion { range } => {
            if range.start > range.end {
                return ApplyOutcome::ResyncRequired;
            }
            let Some(parts) = presentation_parts(&working) else {
                return ApplyOutcome::ResyncRequired;
            };
            if parts.text != shadow.text || !request_range_valid(&parts.text, *range) {
                return ApplyOutcome::ResyncRequired;
            }
            if let Some(composing) = shadow.composing {
                // Una región nueva reemplaza a la que solo marcaba texto ya
                // confirmado. La misma región otra vez no cambia nada.
                if working.composition_is_marking() {
                    working.finish_composition_in_place();
                }
                let current = working
                    .composition_presentation()
                    .map(|presentation| presentation.preedit_range());
                let wanted = utf16_to_char(&parts.text, composing.start)
                    .zip(utf16_to_char(&parts.text, composing.end));
                if current.is_none() || current != wanted {
                    let Some((start, end)) =
                        map_presentation_range(&working, &parts.text, composing)
                    else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    working.set_composition((start, end), String::new(), None);
                    let normalized = working.composition_range().unwrap_or((start, end));
                    let preedit_text = char_slice(working.text(), normalized.0, normalized.1);
                    working.set_composition(normalized, preedit_text, None);
                }
                if !apply_selection_from_shadow(&mut working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
                if !text_and_composing_match(&working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
            } else {
                // Android normaliza una región vacía a composing=None. Es un
                // quitar-span válido, no un mismatch: elegir transaccionalmente
                // entre clear (sin texto previo) y materializar el preedit
                // existente si el shadow conserva su texto.
                if range.start != range.end || utf16_to_char(&shadow.text, range.start).is_none() {
                    return ApplyOutcome::ResyncRequired;
                }
                let preedit_mapping = working.composition_presentation().and_then(|presentation| {
                    let preedit = working.preedit()?;
                    let normalized =
                        normalize_preedit_with_map(&preedit.text, working.is_multiline());
                    let (replaced_start, _) = presentation.replaced_range();
                    let (preedit_start, preedit_end) = presentation.preedit_range();
                    Some((preedit_start, preedit_end, replaced_start, normalized))
                });
                let mut cleared = working.duplicate();
                cleared.clear_preedit();
                let mut committed = working.duplicate();
                if let Some(preedit) = working.preedit() {
                    committed.commit_preedit(preedit.text.clone());
                } else {
                    committed.clear_preedit();
                }
                let mut committed_chosen = false;
                if text_and_composing_match(&cleared, shadow) {
                    working = cleared;
                } else if text_and_composing_match(&committed, shadow)
                    || normalization_corrected(&committed, shadow)
                {
                    working = committed;
                    committed_chosen = true;
                } else {
                    return ApplyOutcome::ResyncRequired;
                }
                let selection_ok = apply_selection_from_shadow(&mut working, shadow);
                if !selection_ok || !text_and_composing_match(&working, shadow) {
                    if !committed_chosen || !normalization_corrected(&working, shadow) {
                        return ApplyOutcome::ResyncRequired;
                    }
                    let Some((preedit_start, preedit_end, replaced_start, normalized)) =
                        preedit_mapping.as_ref()
                    else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some((anchor, caret)) = map_materialized_selection(
                        &parts.text,
                        shadow.selection,
                        *preedit_start,
                        *preedit_end,
                        *replaced_start,
                        normalized,
                        working.text(),
                    ) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    working.set_selection(anchor, caret);
                }
            }
        }
        TextInputOp::SetComposingText { text } => {
            let (start, end) = working
                .composition_range()
                .or_else(|| working.selection())
                .unwrap_or((working.cursor(), working.cursor()));
            if text.is_empty() && shadow.composing.is_none() {
                if start < end {
                    if !working.delete_char_range(start, end) {
                        return ApplyOutcome::ResyncRequired;
                    }
                } else {
                    working.clear_preedit();
                }
                if !apply_selection_from_shadow(&mut working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
                if !text_and_composing_match(&working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
            } else {
                if shadow.composing.is_none() {
                    return ApplyOutcome::ResyncRequired;
                }
                working.set_composition((start, end), text.clone(), None);
                if !apply_selection_from_shadow(&mut working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
                if !text_and_composing_match(&working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
            }
        }
        TextInputOp::CommitText { text } => {
            let (insert_start, insert_end) = working
                .composition_range()
                .or_else(|| working.selection())
                .unwrap_or((working.cursor(), working.cursor()));
            let raw_insert_len = text.chars().count();
            let normalized = normalize_preedit_with_map(text, working.is_multiline());
            let prestate_text = working.text();
            let raw_expected: String = prestate_text
                .chars()
                .take(insert_start)
                .chain(text.chars())
                .chain(prestate_text.chars().skip(insert_end))
                .collect();
            working.commit_preedit(text.clone());
            let selection_ok = apply_selection_from_shadow(&mut working, shadow);
            if !selection_ok || !text_and_composing_match(&working, shadow) {
                if !normalization_corrected(&working, shadow) || raw_expected != shadow.text {
                    return ApplyOutcome::ResyncRequired;
                }
                let Some((anchor, caret)) = map_committed_selection(
                    &shadow.text,
                    shadow.selection,
                    insert_start,
                    raw_insert_len,
                    &normalized,
                    working.text(),
                ) else {
                    return ApplyOutcome::ResyncRequired;
                };
                working.set_selection(anchor, caret);
            }
        }
        TextInputOp::FinishComposing => {
            let finish_mapping = working.composition_presentation().and_then(|presentation| {
                let preedit = working.preedit()?;
                let normalized = normalize_preedit_with_map(&preedit.text, working.is_multiline());
                let (replaced_start, _) = presentation.replaced_range();
                let (preedit_start, preedit_end) = presentation.preedit_range();
                Some((
                    preedit_start,
                    preedit_end,
                    replaced_start,
                    normalized,
                    presentation.text().to_string(),
                ))
            });
            let preedit = working
                .preedit()
                .map(|preedit| (preedit.text.clone(), working.composition_range()));
            match preedit {
                // Con rango explícito, finish materializa la presentación
                // incluso si el preedit es vacío: un rango no colapsado se
                // borra UNA vez (no se restaura con clear_preedit).
                Some((text, Some(_))) => working.commit_preedit(text),
                Some((text, None)) if !text.is_empty() => working.commit_preedit(text),
                Some((_text, None)) => {
                    // Legacy ambiguo (sin rango explícito): comparar el
                    // resultado de commit vacío y de clear contra el shadow.
                    let mut committed = working.duplicate();
                    committed.commit_preedit(String::new());
                    let mut cleared = working.duplicate();
                    cleared.clear_preedit();
                    if committed.text() == shadow.text {
                        working = committed;
                    } else if cleared.text() == shadow.text {
                        working = cleared;
                    } else {
                        return ApplyOutcome::ResyncRequired;
                    }
                }
                None => working.clear_preedit(),
            }
            let selection_ok = apply_selection_from_shadow(&mut working, shadow);
            if !selection_ok || !text_and_composing_match(&working, shadow) {
                if !normalization_corrected(&working, shadow) {
                    return ApplyOutcome::ResyncRequired;
                }
                let Some((preedit_start, preedit_end, replaced_start, normalized, raw_text)) =
                    finish_mapping.as_ref()
                else {
                    return ApplyOutcome::ResyncRequired;
                };
                if raw_text != &shadow.text {
                    return ApplyOutcome::ResyncRequired;
                }
                let Some((anchor, caret)) = map_materialized_selection(
                    raw_text,
                    shadow.selection,
                    *preedit_start,
                    *preedit_end,
                    *replaced_start,
                    normalized,
                    working.text(),
                ) else {
                    return ApplyOutcome::ResyncRequired;
                };
                working.set_selection(anchor, caret);
            }
        }
        TextInputOp::DeleteSurrounding {
            before,
            after,
            code_points,
        } => {
            let Some(parts) = presentation_parts(&working) else {
                return ApplyOutcome::ResyncRequired;
            };
            let Some(ranges) = delete_surrounding_ranges(
                &parts.text,
                parts.selection,
                *before,
                *after,
                *code_points,
            ) else {
                return ApplyOutcome::ResyncRequired;
            };
            let Some(presentation_ranges) = presentation_char_ranges(&parts.text, ranges) else {
                return ApplyOutcome::ResyncRequired;
            };
            let had_preedit = working.preedit().is_some();
            let preserve_composition = shadow.composing.is_some();

            if preserve_composition {
                if !had_preedit {
                    return ApplyOutcome::ResyncRequired;
                }
                let Some(presentation) = working.composition_presentation() else {
                    return ApplyOutcome::ResyncRequired;
                };
                let Some(preedit) = working.preedit() else {
                    return ApplyOutcome::ResyncRequired;
                };
                let old_preedit_text = preedit.text.clone();
                let (_, replaced_end) = presentation.replaced_range();
                let (preedit_start, preedit_end) = presentation.preedit_range();
                let mut confirmed_ranges = Vec::new();
                let mut preedit_ranges = Vec::new();
                for &(start, end) in &presentation_ranges {
                    if end <= preedit_start {
                        confirmed_ranges.push((start, end));
                    } else if start >= preedit_end {
                        confirmed_ranges.push((
                            replaced_end + (start - preedit_end),
                            replaced_end + (end - preedit_end),
                        ));
                    } else {
                        if start < preedit_start {
                            confirmed_ranges.push((start, preedit_start));
                        }
                        if end > preedit_end {
                            confirmed_ranges
                                .push((replaced_end, replaced_end + (end - preedit_end)));
                        }
                        let relative_start = start.max(preedit_start) - preedit_start;
                        let relative_end = end.min(preedit_end) - preedit_start;
                        if relative_start < relative_end {
                            preedit_ranges.push((relative_start, relative_end));
                        }
                    }
                }

                let merged_confirmed = expand_and_merge_ranges(&working, confirmed_ranges);
                for &(start, end) in merged_confirmed.iter().rev() {
                    if !working.delete_char_range_preserving_composition(start, end) {
                        return ApplyOutcome::ResyncRequired;
                    }
                }
                let Some((new_composition_start, new_composition_end)) =
                    working.composition_range()
                else {
                    return ApplyOutcome::ResyncRequired;
                };

                let exact_ranges = merge_char_ranges(preedit_ranges.clone());
                let exact_preedit = remove_char_ranges(&old_preedit_text, &exact_ranges);
                let expanded_relative: Vec<(usize, usize)> = preedit_ranges
                    .iter()
                    .filter_map(|&(start, end)| {
                        grapheme_range_in_text(&old_preedit_text, start, end)
                    })
                    .collect();
                let expanded_ranges = merge_char_ranges(expanded_relative);
                let expanded_preedit = remove_char_ranges(&old_preedit_text, &expanded_ranges);

                let Some(shadow_composing) = shadow.composing else {
                    return ApplyOutcome::ResyncRequired;
                };
                let Some(shadow_bytes) = utf16_range_to_bytes(&shadow.text, shadow_composing)
                else {
                    return ApplyOutcome::ResyncRequired;
                };
                let shadow_preedit = &shadow.text[shadow_bytes];
                if shadow_preedit != exact_preedit.as_str()
                    && shadow_preedit != expanded_preedit.as_str()
                {
                    return ApplyOutcome::ResyncRequired;
                }

                working.set_composition(
                    (new_composition_start, new_composition_end),
                    shadow_preedit.to_string(),
                    None,
                );
                let selection_ok = apply_selection_from_shadow(&mut working, shadow);
                if !selection_ok || !text_and_composing_match(&working, shadow) {
                    // Corrección esperada por expansión de grafema: el shadow
                    // raw sigue justificado por preestado+request y su span de
                    // preedit es coherente; el consumidor emitirá el snapshot
                    // correctivo desde el modelo expandido.
                    let raw_expected = raw_text_after_delete(&parts.text, ranges);
                    let raw_ok = raw_expected.as_deref() == Some(shadow.text.as_str());
                    let expansion_corrective = raw_expected
                        .as_deref()
                        .zip(presentation_parts(&working).map(|parts| parts.text))
                        .is_some_and(|(raw, model)| raw != model.as_str());
                    let raw_range = raw_preedit_range_after_delete(
                        &shadow.text,
                        preedit_start,
                        shadow_preedit.chars().count(),
                        &presentation_ranges,
                    );
                    if !raw_ok || !expansion_corrective || shadow.composing != raw_range {
                        return ApplyOutcome::ResyncRequired;
                    }
                    let preedit_delete_ranges = if shadow_preedit == exact_preedit.as_str() {
                        &exact_ranges
                    } else {
                        &expanded_ranges
                    };
                    let raw_ranges = merge_char_ranges(presentation_ranges.clone());
                    let Some(model_presentation) = working.composition_presentation() else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let (model_preedit_start, model_preedit_end) =
                        model_presentation.preedit_range();
                    let Some(model_parts) = presentation_parts(&working) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let model_len = model_parts.text.chars().count();
                    let map_raw_to_prestate = |offset: u32| -> Option<usize> {
                        let result_char = utf16_to_char(&shadow.text, offset)?;
                        map_result_index_to_prestate(result_char, &raw_ranges)
                    };
                    let map_prestate_to_model = |index: usize| -> Option<usize> {
                        let mapped = if index < preedit_start {
                            map_char_index_through_ranges(index, &merged_confirmed)?
                        } else if index > preedit_end {
                            let confirmed_index = replaced_end + (index - preedit_end);
                            let mapped_confirmed =
                                map_char_index_through_ranges(confirmed_index, &merged_confirmed)?;
                            let suffix = mapped_confirmed.saturating_sub(new_composition_end);
                            model_preedit_end.saturating_add(suffix)
                        } else {
                            let relative = index - preedit_start;
                            let mapped_relative =
                                map_char_index_through_ranges(relative, preedit_delete_ranges)?;
                            model_preedit_start.saturating_add(mapped_relative)
                        };
                        (mapped <= model_len).then_some(mapped)
                    };
                    let Some(anchor_prestate) = map_raw_to_prestate(shadow.selection.anchor) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some(caret_prestate) = map_raw_to_prestate(shadow.selection.caret) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some(anchor_model) = map_prestate_to_model(anchor_prestate) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some(caret_model) = map_prestate_to_model(caret_prestate) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some(anchor_utf16) = char_to_utf16(&model_parts.text, anchor_model) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some(caret_utf16) = char_to_utf16(&model_parts.text, caret_model) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let mapped_shadow = TextInputShadow {
                        text: model_parts.text,
                        selection: Utf16Selection::new(anchor_utf16, caret_utf16),
                        composing: model_parts.composing,
                    };
                    if !apply_selection_from_shadow(&mut working, &mapped_shadow) {
                        return ApplyOutcome::ResyncRequired;
                    }
                }
            } else if had_preedit {
                // El shadow abandonó el span: materializar la presentación del
                // preedit antes de borrar. El mapping usa el resultado
                // NORMALIZADO del preedit, no el conteo crudo.
                let Some(presentation) = working.composition_presentation() else {
                    return ApplyOutcome::ResyncRequired;
                };
                let Some(preedit) = working.preedit() else {
                    return ApplyOutcome::ResyncRequired;
                };
                let preedit_text = preedit.text.clone();
                let normalized = normalize_preedit_with_map(&preedit_text, working.is_multiline());
                let normalized_len = normalized.text.chars().count();
                let confirmed_len = working.char_len();
                let (replaced_start, replaced_end) = presentation.replaced_range();
                let (preedit_start, preedit_end) = presentation.preedit_range();
                let expected_len = confirmed_len
                    .saturating_sub(replaced_end.saturating_sub(replaced_start))
                    .saturating_add(normalized_len);
                let mut materialized_ranges = Vec::new();
                for &(start, end) in &presentation_ranges {
                    if end <= preedit_start {
                        materialized_ranges.push((start, end));
                    } else if start >= preedit_end {
                        materialized_ranges.push((
                            replaced_start + normalized_len + (start - preedit_end),
                            replaced_start + normalized_len + (end - preedit_end),
                        ));
                    } else {
                        if start < preedit_start {
                            materialized_ranges.push((start, preedit_start));
                        }
                        if end > preedit_end {
                            materialized_ranges.push((
                                replaced_start + normalized_len,
                                replaced_start + normalized_len + (end - preedit_end),
                            ));
                        }
                        let relative_start = start.max(preedit_start) - preedit_start;
                        let relative_end = end.min(preedit_end) - preedit_start;
                        if relative_start < relative_end {
                            let mapped_start = replaced_start + normalized.floor[relative_start];
                            let mapped_end = replaced_start + normalized.ceil[relative_end];
                            if mapped_start < mapped_end {
                                materialized_ranges.push((mapped_start, mapped_end));
                            }
                        }
                    }
                }
                working.commit_preedit(preedit_text);
                if working.char_len() != expected_len {
                    return ApplyOutcome::ResyncRequired;
                }
                let merged = expand_and_merge_ranges(&working, materialized_ranges);
                for &(start, end) in merged.iter().rev() {
                    if !working.delete_char_range(start, end) {
                        return ApplyOutcome::ResyncRequired;
                    }
                }
                let selection_ok = apply_selection_from_shadow(&mut working, shadow);
                if !selection_ok || !text_and_composing_match(&working, shadow) {
                    if !normalization_corrected(&working, shadow) {
                        return ApplyOutcome::ResyncRequired;
                    }
                    let raw_expected = raw_text_after_delete(&parts.text, ranges);
                    if raw_expected.as_deref() != Some(shadow.text.as_str()) {
                        return ApplyOutcome::ResyncRequired;
                    }
                    let raw_ranges = merge_char_ranges(presentation_ranges.clone());
                    let target_len = working.text().chars().count();
                    let map = |offset: u32| -> Option<usize> {
                        let result_char = utf16_to_char(&shadow.text, offset)?;
                        let prestate = map_result_index_to_prestate(result_char, &raw_ranges)?;
                        let materialized = map_prestate_index_to_materialized(
                            prestate,
                            preedit_start,
                            preedit_end,
                            replaced_start,
                            &normalized,
                            target_len,
                        )?;
                        let mapped = map_char_index_through_ranges(materialized, &merged)?;
                        (mapped <= target_len).then_some(mapped)
                    };
                    let Some(anchor) = map(shadow.selection.anchor) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    let Some(caret) = map(shadow.selection.caret) else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    working.set_selection(anchor, caret);
                }
            } else {
                let mut confirmed_ranges = Vec::new();
                for range in [ranges.before, ranges.after].into_iter().flatten() {
                    let Some((start, end)) = map_presentation_range(&working, &parts.text, range)
                    else {
                        return ApplyOutcome::ResyncRequired;
                    };
                    if start < end {
                        confirmed_ranges.push((start, end));
                    }
                }
                let merged = expand_and_merge_ranges(&working, confirmed_ranges);
                for &(start, end) in merged.iter().rev() {
                    if !working.delete_char_range(start, end) {
                        return ApplyOutcome::ResyncRequired;
                    }
                }
                let selection_ok = apply_selection_from_shadow(&mut working, shadow);
                if !selection_ok || !text_and_composing_match(&working, shadow) {
                    let raw_matches = shadow.composing.is_none()
                        && working.preedit().is_none()
                        && raw_text_after_delete(&parts.text, ranges).as_deref()
                            == Some(shadow.text.as_str());
                    if !raw_matches {
                        return ApplyOutcome::ResyncRequired;
                    }
                }
            }
        }
        TextInputOp::PerformEditorAction { .. } => unreachable!(),
    }

    let outcome = applied_outcome(state, &working);
    *state = working;
    outcome
}

/// Evento de entrada enviado desde el adaptador hacia el motor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    /// Comando con su shadow completo resultante.
    Command {
        /// Sesión que emite el comando.
        session: SessionId,
        /// Secuencia monótona por sesión; se permiten huecos.
        seq: u64,
        /// Operación solicitada.
        op: TextInputOp,
        /// Estado completo resultante.
        shadow: TextInputShadow,
    },
    /// Fin explícito de la sesión.
    ///
    /// En `Idle` puede abrir una sesión SIN comandos para dejar un tombstone
    /// válido cuando el bridge/foco informa una sesión que nació y murió sin
    /// editar. Es una excepción autorizada por la autoridad de sesión, no un
    /// ID aleatorio; al drenarse, el ID queda retirado.
    EndSession {
        /// Sesión que termina.
        session: SessionId,
        /// Motivo del fin.
        reason: EndReason,
    },
}

impl TextInputEvent {
    /// Sesión a la que pertenece el evento.
    #[must_use]
    pub fn session(&self) -> SessionId {
        match self {
            Self::Command { session, .. } | Self::EndSession { session, .. } => *session,
        }
    }
}

/// Motivo de fin de sesión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// El editor perdió el foco.
    FocusLost,
    /// La app pasó a segundo plano.
    Suspended,
    /// El widget editor fue eliminado.
    Removed,
    /// El adaptador canceló la conexión.
    Cancelled,
}

/// Resultado de aplicar un evento sobre el árbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Evento aplicado.
    Applied {
        /// Hay que repintar.
        repaint: bool,
        /// El texto confirmado cambió (no solo selección/composición).
        text_changed: bool,
    },
    /// Evento de una sesión vieja; se descarta sin tocar el editor.
    StaleSession,
    /// Los índices o el shadow no son consistentes; el adaptador debe reseed.
    ResyncRequired,
}

/// Framing Rust → Java de snapshots completos.
///
/// # Contrato estricto
///
/// * [`TextInputUpdate::Begin`] es **SOLO SESSION START**: metainformación de
///   setup; debe ir seguido de un [`TextInputUpdate::Snapshot`] seed completo.
///   No se repite por lote ni por cambio.
/// * [`TextInputUpdate::Snapshot`] es el seed que sigue a `Begin` y el ÚNICO
///   mensaje para un cambio de texto de una sesión viva.
/// * [`TextInputUpdate::SelectionOnly`] publica cambios de selección o
///   composición cuando el texto no cambió; nunca sustituye a un `Snapshot`
///   pendiente.
/// * [`TextInputUpdate::End`] es **SOLO SESSION END**: cancela el lado Java.
///   No es fin de lote. El [`EndReason`] ya fluye por
///   [`TextInputEvent::EndSession`] de entrada.
#[derive(Debug, Clone, PartialEq)]
pub enum TextInputUpdate {
    /// SESSION START: metainformación de setup; espera el `Snapshot` seed.
    Begin {
        /// Sesión del snapshot seed que sigue.
        session: SessionId,
        /// Revisión del snapshot seed que sigue.
        revision: Revision,
    },
    /// Snapshot completo: seed inicial o cambio de texto de una sesión viva.
    Snapshot(
        /// Snapshot del editor con sesión, revisión y ack.
        TextInputSnapshot,
    ),
    /// Cambio SOLO de selección/composición: el texto no cambió.
    ///
    /// Se emite únicamente cuando el fingerprint del texto es idéntico al del
    /// último `Snapshot` completo de la sesión. Permite al adaptador evitar
    /// recodificar y reemplazar el texto completo.
    SelectionOnly {
        /// Sesión de la que depende el cambio.
        session: SessionId,
        /// Revisión monótona dentro de la sesión.
        revision: Revision,
        /// Último `seq` de comando aplicado por el lado Rust.
        ack_seq: u64,
        /// Selección en offsets UTF-16 sobre el texto del último snapshot.
        selection: Utf16Selection,
        /// Región de composición en offsets UTF-16 sobre ese mismo texto.
        composing: Option<Utf16Range>,
    },
    /// SESSION END: cancela Java; el motivo ya llegó por `EndSession`.
    End {
        /// Sesión que termina.
        session: SessionId,
        /// Revisión del cierre.
        revision: Revision,
    },
}

/// Resultado de encolar un evento en [`TextInputMailbox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputPush {
    /// Evento encolado.
    Enqueued,
    /// Evento de estado reemplazó al tail coalescible de la misma sesión.
    Coalesced,
    /// `seq` duplicado o anterior; se descartó.
    Duplicate,
    /// El evento pertenece a una sesión que ya no es la activa.
    StaleSession,
    /// El shadow o sus rangos no son válidos; la sesión quedó invalidada.
    ResyncRequired,
    /// Se agotó la capacidad/presupuesto o la sesión ya estaba invalidada; la
    /// cola quedó vacía y el mismo ID no se reabre.
    SessionInvalidated,
}

/// Estado de una [`TextInputMailbox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputMailboxState {
    /// No hay sesión abierta.
    Idle,
    /// Se aceptan eventos de esta sesión.
    Open(
        /// Sesión abierta.
        SessionId,
    ),
    /// La sesión se invalidó por overflow o protocolo; requiere reseed.
    SessionInvalidated(
        /// Sesión invalidada.
        SessionId,
    ),
}

/// Mailbox acotada y pura entre el adaptador de plataforma y el motor.
///
/// # Política
///
/// * Mantiene [`TextInputMailbox::len`] y [`TextInputMailbox::bytes`] bajo
///   límites; el segundo incluye [`MAILBOX_EVENT_OVERHEAD_BYTES`] por evento y
///   los bytes UTF-8 de los `String`.
/// * Coalesce SOLO `SetSelection` con `SetSelection` (`std::mem::discriminant`
///   igual), de la misma sesión y con shadow completo. Política CONSERVADORA:
///   `SetComposingText`/`SetComposingRegion` NO se coalescen aunque sean state
///   ops, porque el resultado de la segunda puede depender del preestado,
///   preedit y anclas de composición. Tampoco se cruzan variantes. Los
///   comandos críticos ([`TextInputOp::is_critical`]) nunca se descartan por
///   coalescing.
/// * Un `seq` menor o igual al último encolado es [`TextInputPush::Duplicate`];
///   los huecos de `seq` SÍ se aceptan y no impiden coalescer.
/// * Una sesión distinta a la abierta es [`TextInputPush::StaleSession`]. Los
///   [`SessionId`] son monótonos, asignados por el registrador de sesiones (no
///   aleatorios): al drenar un `EndSession` o invalidar una sesión, su ID queda
///   retirado y un push normal con ID menor o igual es
///   [`TextInputPush::StaleSession`], incluso en estado `Idle`.
/// * Excepción de tombstone: en `Idle`, un `EndSession` puede abrir una sesión
///   SIN comandos cuando el bridge/foco informa una sesión que nació y murió
///   sin editar. Procede de la autoridad de sesión, no de un ID aleatorio; al
///   drenarse retira el ID.
/// * En [`TextInputMailboxState::SessionInvalidated`], un push con el MISMO ID
///   devuelve [`TextInputPush::SessionInvalidated`] y NO reabre la sesión.
///   [`TextInputMailbox::reset`] es la frontera autoritativa para abrirla de
///   nuevo; el core debe usar un ID NUEVO mayor. `reset` retira el ID previo
///   (`Open`/`SessionInvalidated`/`closing`) antes de abrir el nuevo, así que
///   un ID anterior no queda reabrible por un callback tardío.
/// * Al desbordarse la capacidad/presupuesto, o ante un shadow inválido, la
///   cola se vacía y la sesión queda [`TextInputMailboxState::SessionInvalidated`].
///   No hay entrega sin pérdidas ni resync automático.
#[derive(Debug)]
pub struct TextInputMailbox {
    queue: VecDeque<TextInputEvent>,
    capacity: usize,
    byte_budget: usize,
    bytes: usize,
    state: TextInputMailboxState,
    last_seq: Option<u64>,
    last_retired: Option<SessionId>,
    closing: bool,
}

impl TextInputMailbox {
    /// Crea una mailbox con límites explícitos.
    ///
    /// `capacity == 0` o un presupuesto demasiado pequeño hacen que el primer
    /// evento invalide la sesión; no se corrige en silencio.
    #[must_use]
    pub fn new(capacity: usize, byte_budget: usize) -> Self {
        Self {
            queue: VecDeque::new(),
            capacity,
            byte_budget,
            bytes: 0,
            state: TextInputMailboxState::Idle,
            last_seq: None,
            last_retired: None,
            closing: false,
        }
    }

    /// Mailbox con [`DEFAULT_MAILBOX_CAPACITY`] y
    /// [`DEFAULT_MAILBOX_BYTE_BUDGET`].
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_MAILBOX_CAPACITY, DEFAULT_MAILBOX_BYTE_BUDGET)
    }

    /// Capacidad máxima de eventos.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Presupuesto máximo de bytes contabilizados.
    #[must_use]
    pub const fn byte_budget(&self) -> usize {
        self.byte_budget
    }

    /// Bytes contabilizados actualmente (incluye overhead por evento).
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    /// Nº de eventos encolados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// ¿La cola está vacía?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Estado actual.
    #[must_use]
    pub const fn state(&self) -> TextInputMailboxState {
        self.state
    }

    /// Encola (o coalesce) un evento.
    ///
    /// Si la sesión ya está invalidada, un push con el mismo ID devuelve
    /// [`TextInputPush::SessionInvalidated`] y no la reabre; usa
    /// [`TextInputMailbox::reset`] como frontera explícita.
    #[must_use]
    pub fn push(&mut self, event: TextInputEvent) -> TextInputPush {
        let session = event.session();

        if let TextInputMailboxState::SessionInvalidated(invalidated) = self.state {
            if invalidated == session {
                return TextInputPush::SessionInvalidated;
            }
            if self.is_retired(session) {
                // No se reabre un ID retirado/inferior ni se pierde el estado
                // invalidado explícito por un callback tardío.
                return TextInputPush::StaleSession;
            }
            // Una sesión nueva con ID mayor pertenece a otra conexión: se
            // puede aceptar sin reutilizar el estado invalidado.
            self.state = TextInputMailboxState::Idle;
            self.last_seq = None;
            self.closing = false;
        }

        match self.state {
            TextInputMailboxState::Open(open) if open != session => {
                return TextInputPush::StaleSession;
            }
            TextInputMailboxState::Idle => {
                if self.is_retired(session) {
                    return TextInputPush::StaleSession;
                }
                self.state = TextInputMailboxState::Open(session);
                self.last_seq = None;
                self.closing = false;
            }
            TextInputMailboxState::Open(_) | TextInputMailboxState::SessionInvalidated(_) => {}
        }

        if self.closing {
            return TextInputPush::StaleSession;
        }

        if !validate_event(&event) {
            self.invalidate(session);
            return TextInputPush::ResyncRequired;
        }

        let command_seq = match &event {
            TextInputEvent::Command { seq, .. } => Some(*seq),
            TextInputEvent::EndSession { .. } => None,
        };

        if let Some(seq) = command_seq {
            if let Some(last) = self.last_seq
                && seq <= last
            {
                return TextInputPush::Duplicate;
            }

            if should_coalesce_state(&event, self.queue.back(), session) {
                let old_cost = self.queue.back().map_or(0, event_byte_cost);
                let new_cost = event_byte_cost(&event);
                let replaced = self.bytes.saturating_sub(old_cost).saturating_add(new_cost);
                if replaced > self.byte_budget {
                    self.invalidate(session);
                    return TextInputPush::SessionInvalidated;
                }
                self.queue.pop_back();
                self.queue.push_back(event);
                self.bytes = replaced;
                self.last_seq = Some(seq);
                return TextInputPush::Coalesced;
            }

            let cost = event_byte_cost(&event);
            if self.queue.len() >= self.capacity
                || self.bytes.saturating_add(cost) > self.byte_budget
            {
                self.invalidate(session);
                return TextInputPush::SessionInvalidated;
            }

            // El shadow se mueve una sola vez; no se clona.
            self.queue.push_back(event);
            self.bytes = self.bytes.saturating_add(cost);
            self.last_seq = Some(seq);
            TextInputPush::Enqueued
        } else {
            let cost = event_byte_cost(&event);
            if self.queue.len() >= self.capacity
                || self.bytes.saturating_add(cost) > self.byte_budget
            {
                self.invalidate(session);
                return TextInputPush::SessionInvalidated;
            }
            self.queue.push_back(event);
            self.bytes = self.bytes.saturating_add(cost);
            self.closing = true;
            TextInputPush::Enqueued
        }
    }

    fn is_retired(&self, session: SessionId) -> bool {
        self.last_retired.is_some_and(|retired| session <= retired)
    }

    /// Saca el evento más antiguo y ajusta el contador de bytes.
    pub fn pop(&mut self) -> Option<TextInputEvent> {
        let event = self.queue.pop_front()?;
        self.bytes = self.bytes.saturating_sub(event_byte_cost(&event));
        if let TextInputEvent::EndSession { session, .. } = &event {
            self.retire(*session);
            if self.state == TextInputMailboxState::Open(*session) {
                self.state = TextInputMailboxState::Idle;
                self.last_seq = None;
                self.closing = false;
            }
        }
        Some(event)
    }

    /// Abre explícitamente una sesión, descartando la cola anterior.
    ///
    /// Es una FRONTERA AUTORITATIVA de reseed: no reproduce eventos, vacía la
    /// cola y no construye ni envía el snapshot; el llamador debe haber
    /// obtenido antes un snapshot completo válido. Antes de abrir la nueva
    /// sesión RETIRA el ID previo si el estado era `Open`/`SessionInvalidated`
    /// (incluido un `closing` con `EndSession` ya encolado); así un `reset`
    /// autoritativo a un ID menor no deja el ID anterior reabrible por un
    /// callback tardío.
    ///
    /// No borra el high-water de IDs retirados: conserva el máximo entre el
    /// previo y el nuevo. Fuera del ID que este `reset` abre, un push normal en
    /// `Idle` sigue rechazando IDs `<=` al último retirado.
    ///
    /// El core debe usar un ID NUEVO mayor que el último retirado. Reutilizar
    /// el mismo ID (p. ej. para recuperar una sesión invalidada) o uno anterior
    /// queda reservado a tests/resync explícito; `reset` es la única vía que
    /// abre ese ID, no un replay automático.
    pub fn reset(&mut self, session: SessionId) {
        let previous = match self.state {
            TextInputMailboxState::Open(previous)
            | TextInputMailboxState::SessionInvalidated(previous) => Some(previous),
            TextInputMailboxState::Idle => None,
        };
        if let Some(previous) = previous {
            self.retire(previous);
        }
        self.queue.clear();
        self.bytes = 0;
        self.last_seq = None;
        self.closing = false;
        self.retire(session);
        self.state = TextInputMailboxState::Open(session);
    }

    /// Vacía la cola y marca la sesión como invalidada.
    fn invalidate(&mut self, session: SessionId) {
        self.queue.clear();
        self.bytes = 0;
        self.last_seq = None;
        self.closing = false;
        self.retire(session);
        self.state = TextInputMailboxState::SessionInvalidated(session);
    }

    fn retire(&mut self, session: SessionId) {
        self.last_retired = Some(match self.last_retired {
            Some(previous) => previous.max(session),
            None => session,
        });
    }
}

fn should_coalesce_state(
    incoming: &TextInputEvent,
    tail: Option<&TextInputEvent>,
    session: SessionId,
) -> bool {
    let TextInputEvent::Command {
        op: incoming_op, ..
    } = incoming
    else {
        return false;
    };
    let Some(TextInputEvent::Command {
        session: tail_session,
        op: tail_op,
        ..
    }) = tail
    else {
        return false;
    };
    *tail_session == session
        && incoming_op.is_coalescible_state()
        && tail_op.is_coalescible_state()
        && std::mem::discriminant(incoming_op) == std::mem::discriminant(tail_op)
}

fn event_byte_cost(event: &TextInputEvent) -> usize {
    MAILBOX_EVENT_OVERHEAD_BYTES
        + match event {
            TextInputEvent::Command { op, shadow, .. } => {
                shadow.text.len().saturating_add(op.text_len())
            }
            TextInputEvent::EndSession { .. } => 0,
        }
}

fn validate_event(event: &TextInputEvent) -> bool {
    let TextInputEvent::Command { op, shadow, .. } = event else {
        return true;
    };
    if !text_within_limit(&shadow.text) {
        return false;
    }
    if !validate_utf16_selection(&shadow.text, shadow.selection) {
        return false;
    }
    if let Some(composing) = shadow.composing
        && !validate_utf16_range(&shadow.text, composing)
    {
        return false;
    }
    if !op_text_within_limit(op) {
        return false;
    }
    // `op` es la PETICIÓN de Java y `shadow` el RESULTADO tras aplicarla al
    // modelo. No se comparan: el clamping de selección/región, la
    // normalización o un `SetComposingText` vacío que limpia la composición
    // son transformaciones legales. El apply del registro edita el modelo y compara
    // el full shadow; la mailbox solo valida invariantes del shadow y tamaño
    // del payload.
    true
}

fn op_text_within_limit(op: &TextInputOp) -> bool {
    match op {
        TextInputOp::SetComposingText { text } | TextInputOp::CommitText { text } => {
            text_within_limit(text)
        }
        _ => true,
    }
}

/// Extracción de preedit desde un shadow; NO es directamente
/// `TextEditState::set_preedit`.
///
/// `composing_range` está en coordenadas de PRESENTACIÓN (el `shadow.text`
/// completo), no en coordenadas del texto confirmado del modelo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextInputPreedit<'a> {
    /// Texto de composición (UTF-8) extraído del shadow.
    pub text: &'a str,
    /// Cursor de composición en BYTES UTF-8 relativos a `text`, ordenado.
    pub cursor: (usize, usize),
    /// Rango de composición en offsets UTF-16 del texto de PRESENTACIÓN
    /// (`shadow.text`), no del modelo confirmado.
    pub composing_range: Utf16Range,
}

/// Extrae texto, cursor y rango de composición desde un shadow.
///
/// `shadow.composing` define la región de composición y `shadow.selection` el
/// cursor/selección de `InputConnection`. Ambos son offsets UTF-16 absolutos
/// sobre `shadow.text` de PRESENTACIÓN.
///
/// # No reconcilia con el modelo
///
/// Este helper SOLO extrae del shadow: no construye el rango confirmado ni
/// valida que el shadow sea el resultado correcto de la op. En particular,
/// `composing_range` está en coordenadas de presentación. Para alimentar
/// `TextEditState::set_preedit`, el consumidor debe partir del PREESTADO
/// confirmado del modelo y adaptar el rango con la
/// `CompositionPresentation` actual (p. ej. `confirmed_index`) y el
/// `composing_range`; no debe inventar un rango confirmado sin ese modelo.
/// El apply del registro edita primero el modelo y después compara el
/// full shadow; `SetComposingRegion` corresponde a un `set_composition`
/// explícito.
///
/// * La selección se CLAMPEA explícitamente a `[composing.start,
///   composing.end]` antes de restar el inicio del preedit: si `InputConnection`
///   reporta una selección fuera de la región (p. ej. justo después de
///   `finishComposingText`), no se sale del preedit.
/// * `cursor` son BYTES UTF-8 relativos a `text`, ordenado; la dirección
///   original de la selección no se usa aquí y el shadow la conserva.
/// * Devuelve `None` si no hay composición, si un offset cae dentro de un par
///   sustituto o si el rango de composición es inválido. Nunca panickea ni
///   corrige en silencio un índice inválido.
#[must_use]
pub fn preedit_utf8(shadow: &TextInputShadow) -> Option<TextInputPreedit<'_>> {
    let composing = shadow.composing?;
    let composing_bytes = utf16_range_to_bytes(&shadow.text, composing)?;
    if !validate_utf16_selection(&shadow.text, shadow.selection) {
        return None;
    }

    let start = shadow
        .selection
        .start()
        .max(composing.start)
        .min(composing.end);
    let end = shadow
        .selection
        .end()
        .max(composing.start)
        .min(composing.end);
    let start_byte = utf16_to_byte(&shadow.text, start)? - composing_bytes.start;
    let end_byte = utf16_to_byte(&shadow.text, end)? - composing_bytes.start;

    Some(TextInputPreedit {
        text: &shadow.text[composing_bytes],
        cursor: (start_byte, end_byte),
        composing_range: composing,
    })
}

/// Dos rangos de borrado que NUNCA incluyen la selección.
///
/// Preservar la selección exige dos rangos separados (antes y después) en vez
/// de un único rango que la atraviese. Cada rango es ordenado y está en offsets
/// UTF-16 sobre el texto PREESTADO (antes de borrar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeleteSurroundingRanges {
    /// Rango del preestado inmediatamente anterior al inicio ordenado de la
    /// selección.
    pub before: Option<Utf16Range>,
    /// Rango del preestado inmediatamente posterior al fin ordenado de la
    /// selección.
    pub after: Option<Utf16Range>,
}

/// Resuelve `DeleteSurrounding` en dos rangos que excluyen la selección.
///
/// # Contrato
///
/// * `text`/`selection` son el PREESTADO del editor **ANTES** de aplicar el
///   borrado, NO el `shadow.text` posterior. Los rangos devueltos se aplican a
///   ese preestado.
/// * Ejemplo: `"hello"` con caret/selección colapsada en 2 y `before = 1`
///   devuelve `before = [1,2)`; aplicado al preestado queda `"hllo"`.
/// * La selección usa su inicio/fin ORDENADOS para calcular los borrados, pero
///   el preestado conserva `anchor`/`caret` sin cambios: la dirección no se
///   pierde porque este helper no la reescribe.
/// * `code_points == true`: `before`/`after` cuentan code points (chars de
///   Rust) y se convierten a fronteras UTF-16 válidas.
/// * `code_points == false`: cuentan unidades UTF-16. Si el corte cae dentro
///   de un par sustituto, se ajusta HACIA DENTRO (el inicio del borrado avanza
///   y el fin retrocede), de modo que se borran menos unidades de las pedidas
///   pero nunca medio par sustituto. No se rechaza el comando por un corte
///   interior: los contadores de Java se interpretan como un máximo.
/// * Los contadores que exceden el texto se clampan a los extremos.
/// * Devuelve `None` si la selección no cae en fronteras UTF-16 válidas.
#[must_use]
pub fn delete_surrounding_ranges(
    text: &str,
    selection: Utf16Selection,
    before: u32,
    after: u32,
    code_points: bool,
) -> Option<DeleteSurroundingRanges> {
    if !validate_utf16_selection(text, selection) {
        return None;
    }
    let selected = selection.ordered();
    let (before_range, after_range) = if code_points {
        let start_char = utf16_to_char(text, selected.start)?;
        let end_char = utf16_to_char(text, selected.end)?;
        let char_len = text.chars().count();
        let before_chars = usize::try_from(before).unwrap_or(usize::MAX);
        let after_chars = usize::try_from(after).unwrap_or(usize::MAX);
        let start = char_to_utf16(text, start_char.saturating_sub(before_chars))?;
        let end = char_to_utf16(text, end_char.saturating_add(after_chars).min(char_len))?;
        (
            range_before(start, selected.start),
            range_after(selected.end, end),
        )
    } else {
        let text_len = utf16_len(text)?;
        let start = ceil_utf16_boundary(text, selected.start.saturating_sub(before))?;
        let end = floor_utf16_boundary(text, selected.end.saturating_add(after).min(text_len))?;
        (
            range_before(start, selected.start),
            range_after(selected.end, end),
        )
    };
    Some(DeleteSurroundingRanges {
        before: before_range,
        after: after_range,
    })
}

fn range_before(start: u32, selected_start: u32) -> Option<Utf16Range> {
    if start < selected_start {
        Some(Utf16Range::new(start, selected_start))
    } else {
        None
    }
}

fn range_after(selected_end: u32, end: u32) -> Option<Utf16Range> {
    if selected_end < end {
        Some(Utf16Range::new(selected_end, end))
    } else {
        None
    }
}

/// Longitud en unidades UTF-16 de `text`, o `None` si supera
/// [`MAX_TEXT_BYTES`] o no cabe en `u32`.
///
/// La comprobación de overflow es explícita: no hay truncado silencioso.
#[must_use]
pub fn utf16_len(text: &str) -> Option<u32> {
    if !text_within_limit(text) {
        return None;
    }
    let mut units = 0u32;
    for ch in text.chars() {
        units = units.checked_add(ch.len_utf16() as u32)?;
    }
    Some(units)
}

/// ¿El texto cabe en [`MAX_TEXT_BYTES`]?
#[must_use]
pub const fn text_within_limit(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES
}

/// Byte UTF-8 de un offset UTF-16, solo si el offset es una frontera válida.
///
/// * `None` si `offset` está fuera de `0..=utf16_len`, si cae dentro de un par
///   sustituto o si el texto supera [`MAX_TEXT_BYTES`].
/// * No hay clamp: para un ajuste explícito usa [`floor_utf16_boundary`] o
///   [`ceil_utf16_boundary`].
#[must_use]
pub fn utf16_to_byte(text: &str, offset: u32) -> Option<usize> {
    if !text_within_limit(text) {
        return None;
    }
    let mut units = 0u32;
    for (byte, ch) in text.char_indices() {
        if units == offset {
            return Some(byte);
        }
        let next = units.checked_add(ch.len_utf16() as u32)?;
        if offset < next {
            // offset > units y < next: cae dentro del par sustituto.
            return None;
        }
        units = next;
    }
    if units == offset {
        Some(text.len())
    } else {
        None
    }
}

/// Índice de char de un offset UTF-16, solo si es una frontera válida.
#[must_use]
pub fn utf16_to_char(text: &str, offset: u32) -> Option<usize> {
    let byte = utf16_to_byte(text, offset)?;
    Some(text[..byte].chars().count())
}

/// Offset UTF-16 de un índice de char, con comprobación de rango.
///
/// Devuelve `None` si `char_index` supera el número de chars o si el texto
/// excede [`MAX_TEXT_BYTES`]. Un índice de char nunca parte un par sustituto,
/// porque cada char completo mide 1 o 2 unidades UTF-16.
#[must_use]
pub fn char_to_utf16(text: &str, char_index: usize) -> Option<u32> {
    if !text_within_limit(text) {
        return None;
    }
    let mut units = 0u32;
    let mut chars = text.chars();
    for _ in 0..char_index {
        let ch = chars.next()?;
        units = units.checked_add(ch.len_utf16() as u32)?;
    }
    Some(units)
}

/// Como [`char_to_utf16`], pero CLAMPEA `char_index` al número de chars.
///
/// Devuelve `Some(utf16_len)` si el índice se pasa del final. Sigue devolviendo
/// `None` si el texto excede [`MAX_TEXT_BYTES`] o la longitud no cabe en `u32`.
#[must_use]
pub fn char_to_utf16_clamped(text: &str, char_index: usize) -> Option<u32> {
    if !text_within_limit(text) {
        return None;
    }
    let mut units = 0u32;
    for (index, ch) in text.chars().enumerate() {
        if index == char_index {
            return Some(units);
        }
        units = units.checked_add(ch.len_utf16() as u32)?;
    }
    Some(units)
}

/// Offset UTF-16 de un byte UTF-8, solo si `byte` es frontera de char.
#[must_use]
pub fn byte_to_utf16(text: &str, byte: usize) -> Option<u32> {
    if !text_within_limit(text) || byte > text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    let mut units = 0u32;
    for ch in text[..byte].chars() {
        units = units.checked_add(ch.len_utf16() as u32)?;
    }
    Some(units)
}

/// Rango de bytes UTF-8 correspondiente a un [`Utf16Range`] válido.
///
/// Devuelve `None` si el rango está invertido, fuera de rango o cae dentro de
/// un par sustituto. No ajusta en silencio.
#[must_use]
pub fn utf16_range_to_bytes(text: &str, range: Utf16Range) -> Option<Range<usize>> {
    if range.start > range.end {
        return None;
    }
    let start = utf16_to_byte(text, range.start)?;
    let end = utf16_to_byte(text, range.end)?;
    Some(start..end)
}

/// ¿El rango cae en fronteras UTF-16 válidas de `text`?
#[must_use]
pub fn validate_utf16_range(text: &str, range: Utf16Range) -> bool {
    utf16_range_to_bytes(text, range).is_some()
}

/// ¿Ancla y caret caen en fronteras UTF-16 válidas de `text`?
///
/// No exige selección ordenada: la dirección es válida en este protocolo.
#[must_use]
pub fn validate_utf16_selection(text: &str, selection: Utf16Selection) -> bool {
    utf16_to_byte(text, selection.anchor).is_some()
        && utf16_to_byte(text, selection.caret).is_some()
}

/// Mayor frontera UTF-16 `<= offset` (clamp explícito hacia atrás).
///
/// Si `offset` cae dentro de un par sustituto, retrocede al inicio del par.
/// Devuelve `None` si `offset` supera la longitud o el texto es demasiado
/// grande.
#[must_use]
pub fn floor_utf16_boundary(text: &str, offset: u32) -> Option<u32> {
    if !text_within_limit(text) {
        return None;
    }
    let mut units = 0u32;
    for ch in text.chars() {
        if units == offset {
            return Some(units);
        }
        let next = units.checked_add(ch.len_utf16() as u32)?;
        if offset < next {
            return Some(units);
        }
        units = next;
    }
    if units == offset { Some(units) } else { None }
}

/// Menor frontera UTF-16 `>= offset` (clamp explícito hacia delante).
///
/// Si `offset` cae dentro de un par sustituto, avanza al final del par.
/// Devuelve `None` si `offset` supera la longitud o el texto es demasiado
/// grande.
#[must_use]
pub fn ceil_utf16_boundary(text: &str, offset: u32) -> Option<u32> {
    if !text_within_limit(text) {
        return None;
    }
    let mut units = 0u32;
    for ch in text.chars() {
        if units == offset {
            return Some(units);
        }
        let next = units.checked_add(ch.len_utf16() as u32)?;
        if offset < next {
            return Some(next);
        }
        units = next;
    }
    if units == offset { Some(units) } else { None }
}

/// Normaliza un `ack` recibido de Java contra el último `seq` enviado.
///
/// Devuelve `Some(ack_seq)` si `ack_seq <= last_sent_seq`; devuelve `None` si
/// el ack está por delante de lo emitido. No hace clamp silencioso.
///
/// [`TextInputSnapshot::is_stale_against`] requiere un ack ya validado; si
/// `normalize_ack` devuelve `None`, no compares el snapshot como si el ack
/// fuera bueno: recházalo/reseed.
#[must_use]
pub const fn normalize_ack(ack_seq: u64, last_sent_seq: u64) -> Option<u64> {
    if ack_seq <= last_sent_seq {
        Some(ack_seq)
    } else {
        None
    }
}

/// ¿`ack_seq` cubre el comando `seq`?
#[must_use]
pub const fn ack_covers(ack_seq: u64, seq: u64) -> bool {
    ack_seq >= seq
}

/// Snapshot del editor obtenido de un [`WidgetTree`].
///
/// Es un trait object `Box<dyn Fn...>` (NO un fn pointer) para que el closure
/// pueda capturar estado del widget: `Rc<Cell<_>>`, `Rc<RefCell<_>>`, ids de
/// `TextField`/`TextArea`, visuals, etc. Las capturas deben ser `'static`; no
/// se usa un singleton/estado global. Se ejecuta en el hilo del árbol.
///
/// El valor devuelto NO se valida aquí: el proveedor puede producir un
/// snapshot incompleto/inconsistente. El emisor del core debe llamar a
/// [`validate_editor_snapshot`] (o [`TextInputSnapshot::validate`]) antes de
/// entregarlo a Java.
pub type TextInputSnapshotFn = Box<dyn Fn(&WidgetTree) -> TextInputEditorSnapshot>;

/// Aplicación de un evento sobre un [`WidgetTree`].
///
/// Es un `Box<dyn FnMut...>` porque la implementación puede mantener estado de
/// binding; se ejecuta en el hilo del árbol, nunca en el hilo Java.
pub type TextInputApplyFn = Box<dyn FnMut(&mut WidgetTree, &TextInputEvent) -> Disposition>;

/// Registro del protocolo instalado en un [`WidgetTree`].
///
/// Ambos callbacks son `Box<dyn ...>`: `snapshot` es `Fn` (puede capturar
/// estado compartido vía `Rc<Cell>`/`Rc<RefCell>`) y `apply` es `FnMut`
/// (puede mutar estado propio del binding). No hay fn pointers, singleton ni
/// estado global.
///
/// # Reentrancia
///
/// `snapshot` y `apply` NO son reentrantes. No llames a `snapshot` desde
/// `apply` ni vuelvas a entrar en este registro mientras el [`WidgetTree`] esté
/// prestado. El motor drena la mailbox y aplica cada evento fuera del despacho
/// de layout/eventos; el snapshot siguiente se toma después de terminar esa
/// aplicación, nunca dentro de ella.
///
/// Se instala por árbol; no extiende `EngineConfig` ni `ImeEvent`.
pub struct TextInputRegistration {
    snapshot_fn: TextInputSnapshotFn,
    apply_fn: TextInputApplyFn,
}

impl TextInputRegistration {
    /// Construye el registro con el snapshot `Fn` y la aplicación `FnMut`.
    #[must_use]
    pub fn new(snapshot_fn: TextInputSnapshotFn, apply_fn: TextInputApplyFn) -> Self {
        Self {
            snapshot_fn,
            apply_fn,
        }
    }

    /// Obtiene el snapshot del editor para `tree`.
    ///
    /// Devuelve el valor del proveedor SIN validarlo; el core que lo emita debe
    /// llamar a [`validate_editor_snapshot`] antes de entregarlo a Java.
    /// Llamada no reentrante: no debe invocarse desde dentro de `apply`.
    #[must_use]
    pub fn snapshot(&self, tree: &WidgetTree) -> TextInputEditorSnapshot {
        (self.snapshot_fn)(tree)
    }

    /// Aplica `event` sobre `tree` y devuelve la disposición.
    ///
    /// La implementación debe editar PRIMERO el modelo del editor con la
    /// operación (petición) y después comparar/validar el full shadow
    /// resultante; no debe rechazar la petición solo porque difiera del
    /// postestado por clamping/normalización. `SetComposingRegion` se traduce
    /// a un `set_composition` explícito en el modelo.
    ///
    /// Llamada no reentrante: no debe solicitar un snapshot ni aplicar otro
    /// evento desde el propio callback.
    pub fn apply(&mut self, tree: &mut WidgetTree, event: &TextInputEvent) -> Disposition {
        (self.apply_fn)(tree, event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextRect;
    use crate::text_edit::TextEditState;
    use crate::tree::WidgetTree;

    fn command(session: u64, seq: u64, op: TextInputOp, shadow: TextInputShadow) -> TextInputEvent {
        TextInputEvent::Command {
            session: SessionId::new(session),
            seq,
            op,
            shadow,
        }
    }

    fn shadow(text: &str, anchor: u32, caret: u32) -> TextInputShadow {
        TextInputShadow {
            text: text.to_string(),
            selection: Utf16Selection::new(anchor, caret),
            composing: None,
        }
    }

    fn shadow_with_composing(
        text: &str,
        anchor: u32,
        caret: u32,
        composing: Option<Utf16Range>,
    ) -> TextInputShadow {
        TextInputShadow {
            text: text.to_string(),
            selection: Utf16Selection::new(anchor, caret),
            composing,
        }
    }

    fn editor_snapshot(state: &TextEditState) -> TextInputEditorSnapshot {
        editor_snapshot_from_edit(
            state,
            TextInputKind::SingleLine,
            KeyboardType::Text,
            TextInputAction::None,
            None,
        )
        .expect("snapshot válido")
    }

    fn commit(session: u64, seq: u64, text: &str) -> TextInputEvent {
        let len = utf16_len(text).unwrap();
        command(
            session,
            seq,
            TextInputOp::CommitText {
                text: text.to_string(),
            },
            shadow(text, len, len),
        )
    }

    fn composing(session: u64, seq: u64, text: &str) -> TextInputEvent {
        let len = utf16_len(text).unwrap();
        command(
            session,
            seq,
            TextInputOp::SetComposingText {
                text: text.to_string(),
            },
            TextInputShadow {
                text: text.to_string(),
                selection: Utf16Selection::new(len, len),
                composing: Some(Utf16Range::new(0, len)),
            },
        )
    }

    fn end_session(session: u64, reason: EndReason) -> TextInputEvent {
        TextInputEvent::EndSession {
            session: SessionId::new(session),
            reason,
        }
    }

    #[test]
    fn utf16_len_counts_bmp_and_supplementary_units() {
        assert_eq!(utf16_len("ñ"), Some(1));
        assert_eq!(utf16_len("😀"), Some(2));
        let family = "👨\u{200D}👩\u{200D}👧\u{200D}👦";
        let units = family.encode_utf16().count() as u32;
        assert_eq!(utf16_len(family), Some(units));
        assert_eq!(utf16_to_byte(family, 1), None, "interior del primer emoji");
        assert_eq!(utf16_to_byte(family, 2), Some(4));
        assert_eq!(utf16_to_byte(family, 3), Some(7), "tras el ZWJ");
        assert_eq!(utf16_to_byte(family, units), Some(family.len()));
    }

    #[test]
    fn utf16_offsets_reject_surrogate_interior() {
        let text = "a😀b";
        assert_eq!(utf16_to_byte(text, 0), Some(0));
        assert_eq!(utf16_to_byte(text, 1), Some(1));
        assert_eq!(utf16_to_byte(text, 2), None, "interior del par sustituto");
        assert_eq!(utf16_to_byte(text, 3), Some(5));
        assert_eq!(utf16_to_byte(text, 4), Some(6));
        assert_eq!(utf16_to_byte(text, 5), None);
        assert_eq!(utf16_to_char(text, 2), None);
        assert_eq!(utf16_to_char(text, 3), Some(2));
    }

    #[test]
    fn char_to_utf16_is_checked_and_clamped() {
        let text = "a😀b";
        assert_eq!(char_to_utf16(text, 0), Some(0));
        assert_eq!(char_to_utf16(text, 1), Some(1));
        assert_eq!(char_to_utf16(text, 2), Some(3));
        assert_eq!(char_to_utf16(text, 3), Some(4));
        assert_eq!(char_to_utf16(text, 4), None);
        assert_eq!(char_to_utf16_clamped(text, 4), Some(4));
        assert_eq!(char_to_utf16_clamped(text, usize::MAX), Some(4));
    }

    #[test]
    fn byte_to_utf16_rejects_non_boundary() {
        let text = "a😀b";
        assert_eq!(byte_to_utf16(text, 0), Some(0));
        assert_eq!(byte_to_utf16(text, 1), Some(1));
        assert_eq!(byte_to_utf16(text, 2), None);
        assert_eq!(byte_to_utf16(text, 5), Some(3));
        assert_eq!(byte_to_utf16(text, 6), Some(4));
    }

    #[test]
    fn selection_reverse_preserves_direction() {
        let selection = Utf16Selection::new(3, 1);
        assert!(selection.is_reverse());
        assert_eq!(selection.anchor, 3);
        assert_eq!(selection.caret, 1);
        assert_eq!(selection.start(), 1);
        assert_eq!(selection.end(), 3);
        assert_eq!(selection.ordered(), Utf16Range::new(1, 3));
        assert_ne!(selection, Utf16Selection::new(1, 3));
    }

    #[test]
    fn invalid_utf16_ranges_are_rejected() {
        let text = "😀";
        assert!(!validate_utf16_range(text, Utf16Range::new(0, 1)));
        assert!(validate_utf16_range(text, Utf16Range::new(0, 2)));
        assert!(!validate_utf16_range(text, Utf16Range::new(2, 1)));
        assert_eq!(utf16_range_to_bytes(text, Utf16Range::new(0, 1)), None);
    }

    #[test]
    fn inverted_range_len_saturates_without_panic() {
        let range = Utf16Range::new(5, 2);
        assert_eq!(range.len(), 0);
        assert!(range.is_empty());
        assert!(!validate_utf16_range("abcdef", range));
    }

    #[test]
    fn preedit_cursor_is_utf8_bytes_and_clamps_to_composing() {
        let shadow = TextInputShadow {
            text: "ab😀cd".to_string(),
            selection: Utf16Selection::new(1, 5),
            composing: Some(Utf16Range::new(2, 4)),
        };
        let preedit = preedit_utf8(&shadow).expect("preedit válido");
        assert_eq!(preedit.text, "😀");
        assert_eq!(preedit.cursor, (0, 4));
        assert_eq!(preedit.composing_range, Utf16Range::new(2, 4));

        let accented = TextInputShadow {
            text: "ñ".to_string(),
            selection: Utf16Selection::new(1, 0),
            composing: Some(Utf16Range::new(0, 1)),
        };
        let preedit = preedit_utf8(&accented).expect("preedit válido");
        assert_eq!(preedit.text, "ñ");
        assert_eq!(preedit.cursor, (0, 2));
        assert_eq!(preedit.composing_range, Utf16Range::new(0, 1));
    }

    #[test]
    fn preedit_extracts_region_without_reconciling_confirmed_text() {
        let shadow = TextInputShadow {
            text: "hello".to_string(),
            selection: Utf16Selection::new(5, 5),
            composing: Some(Utf16Range::new(1, 3)),
        };
        let preedit = preedit_utf8(&shadow).expect("preedit válido");
        assert_eq!(preedit.text, "el");
        assert_eq!(preedit.composing_range, Utf16Range::new(1, 3));
        assert_eq!(preedit.cursor, (2, 2));
    }

    #[test]
    fn preedit_rejects_invalid_boundary() {
        let shadow = TextInputShadow {
            text: "😀".to_string(),
            selection: Utf16Selection::new(0, 1),
            composing: Some(Utf16Range::new(0, 2)),
        };
        assert_eq!(preedit_utf8(&shadow), None);
    }

    #[test]
    fn delete_ranges_exclude_selection() {
        let ranges = delete_surrounding_ranges("abcdef", Utf16Selection::new(4, 2), 1, 1, false)
            .expect("selección válida");
        assert_eq!(ranges.before, Some(Utf16Range::new(1, 2)));
        assert_eq!(ranges.after, Some(Utf16Range::new(4, 5)));
    }

    #[test]
    fn delete_ranges_operate_on_prestate_not_post_shadow() {
        // "hello" caret 2; before=1 borra "e" y el resultado esperado es
        // "hllo". El helper NO recibe el shadow posterior.
        let ranges = delete_surrounding_ranges("hello", Utf16Selection::new(2, 2), 1, 0, false)
            .expect("selección válida");
        assert_eq!(ranges.before, Some(Utf16Range::new(1, 2)));
        assert_eq!(ranges.after, None);
    }

    #[test]
    fn delete_ranges_do_not_split_surrogate_pairs() {
        let text = "a😀b";
        let ranges = delete_surrounding_ranges(text, Utf16Selection::new(3, 3), 1, 1, false)
            .expect("selección válida");
        assert_eq!(ranges.before, None, "no borra medio par sustituto");
        assert_eq!(ranges.after, Some(Utf16Range::new(3, 4)));

        let ranges = delete_surrounding_ranges(text, Utf16Selection::new(3, 3), 2, 0, false)
            .expect("selección válida");
        assert_eq!(ranges.before, Some(Utf16Range::new(1, 3)));

        let ranges = delete_surrounding_ranges(text, Utf16Selection::new(1, 1), 0, 1, false)
            .expect("selección válida");
        assert_eq!(ranges.after, None, "no borra medio par sustituto");

        let ranges = delete_surrounding_ranges(text, Utf16Selection::new(1, 1), 0, 2, false)
            .expect("selección válida");
        assert_eq!(ranges.after, Some(Utf16Range::new(1, 3)));
    }

    #[test]
    fn delete_ranges_count_code_points() {
        let text = "a😀b";
        let ranges = delete_surrounding_ranges(text, Utf16Selection::new(3, 3), 1, 0, true)
            .expect("selección válida");
        assert_eq!(ranges.before, Some(Utf16Range::new(1, 3)));

        let ranges = delete_surrounding_ranges(text, Utf16Selection::new(1, 1), 0, 1, true)
            .expect("selección válida");
        assert_eq!(ranges.after, Some(Utf16Range::new(1, 3)));
    }

    #[test]
    fn delete_ranges_reject_invalid_selection() {
        assert_eq!(
            delete_surrounding_ranges("😀", Utf16Selection::new(0, 1), 1, 1, false),
            None
        );
    }

    #[test]
    fn mailbox_rejects_stale_session_and_reopens_after_end() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(mailbox.push(commit(1, 1, "a")), TextInputPush::Enqueued);
        assert_eq!(mailbox.push(commit(2, 1, "b")), TextInputPush::StaleSession);
        assert_eq!(
            mailbox.push(end_session(1, EndReason::FocusLost)),
            TextInputPush::Enqueued
        );
        assert!(mailbox.pop().is_some());
        assert_eq!(
            mailbox.push(commit(2, 1, "b")),
            TextInputPush::StaleSession,
            "la sesión antigua aún está cerrando"
        );
        assert!(mailbox.pop().is_some());
        assert_eq!(mailbox.state(), TextInputMailboxState::Idle);
        assert_eq!(
            mailbox.push(commit(1, 1, "late")),
            TextInputPush::StaleSession,
            "EndSession drenado no reabre su ID"
        );
        assert_eq!(mailbox.push(commit(2, 1, "b")), TextInputPush::Enqueued);
    }

    #[test]
    fn mailbox_stale_event_does_not_invalidate_current_session() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(mailbox.push(commit(1, 1, "a")), TextInputPush::Enqueued);
        let selection = Utf16Selection::new(0, 1);
        let stale = command(
            2,
            1,
            TextInputOp::SetSelection { selection },
            TextInputShadow {
                text: "😀".to_string(),
                selection,
                composing: None,
            },
        );
        assert_eq!(mailbox.push(stale), TextInputPush::StaleSession);
        assert_eq!(
            mailbox.state(),
            TextInputMailboxState::Open(SessionId::new(1))
        );
        assert_eq!(mailbox.len(), 1);
    }

    #[test]
    fn mailbox_detects_duplicate_seq_and_allows_gaps() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(mailbox.push(commit(1, 5, "a")), TextInputPush::Enqueued);
        assert_eq!(mailbox.push(commit(1, 5, "a")), TextInputPush::Duplicate);
        assert_eq!(mailbox.push(commit(1, 4, "a")), TextInputPush::Duplicate);
        assert_eq!(mailbox.push(commit(1, 7, "a")), TextInputPush::Enqueued);
    }

    #[test]
    fn mailbox_coalesces_same_state_variant_only() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let first_selection = Utf16Selection::new(5, 5);
        assert_eq!(
            mailbox.push(command(
                1,
                1,
                TextInputOp::SetSelection {
                    selection: first_selection,
                },
                TextInputShadow {
                    text: "hello".to_string(),
                    selection: first_selection,
                    composing: None,
                },
            )),
            TextInputPush::Enqueued
        );
        let second_selection = Utf16Selection::new(0, 0);
        let second = command(
            1,
            5,
            TextInputOp::SetSelection {
                selection: second_selection,
            },
            TextInputShadow {
                text: "hello".to_string(),
                selection: second_selection,
                composing: None,
            },
        );
        assert_eq!(mailbox.push(second), TextInputPush::Coalesced);
        assert_eq!(mailbox.len(), 1);
        assert_eq!(
            mailbox.bytes(),
            MAILBOX_EVENT_OVERHEAD_BYTES + "hello".len()
        );
        let event = mailbox.pop().expect("evento coalescido");
        match event {
            TextInputEvent::Command { seq, .. } => assert_eq!(seq, 5),
            TextInputEvent::EndSession { .. } => panic!("se esperaba comando"),
        }
        assert_eq!(mailbox.bytes(), 0);
    }

    #[test]
    fn mailbox_does_not_coalesce_different_state_variants() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let region = command(
            1,
            10,
            TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 3),
            },
            TextInputShadow {
                text: "hello".to_string(),
                selection: Utf16Selection::new(5, 5),
                composing: Some(Utf16Range::new(1, 3)),
            },
        );
        assert_eq!(mailbox.push(region), TextInputPush::Enqueued);
        let composing_text = command(
            1,
            11,
            TextInputOp::SetComposingText {
                text: "X".to_string(),
            },
            TextInputShadow {
                text: "hXlo".to_string(),
                selection: Utf16Selection::new(2, 2),
                composing: Some(Utf16Range::new(1, 2)),
            },
        );
        assert_eq!(mailbox.push(composing_text), TextInputPush::Enqueued);
        assert_eq!(mailbox.len(), 2);

        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(
            mailbox.push(composing(1, 1, "hello")),
            TextInputPush::Enqueued
        );
        let selection = Utf16Selection::new(5, 5);
        assert_eq!(
            mailbox.push(command(
                1,
                2,
                TextInputOp::SetSelection { selection },
                TextInputShadow {
                    text: "hello".to_string(),
                    selection,
                    composing: Some(Utf16Range::new(0, 5)),
                },
            )),
            TextInputPush::Enqueued
        );
        assert_eq!(mailbox.len(), 2);
    }

    #[test]
    fn mailbox_critical_op_is_a_coalescing_barrier() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let first_selection = Utf16Selection::new(1, 1);
        assert_eq!(
            mailbox.push(command(
                1,
                1,
                TextInputOp::SetSelection {
                    selection: first_selection,
                },
                TextInputShadow {
                    text: "a".to_string(),
                    selection: first_selection,
                    composing: None,
                },
            )),
            TextInputPush::Enqueued
        );
        assert_eq!(
            mailbox.push(command(
                1,
                2,
                TextInputOp::CommitText {
                    text: "a".to_string(),
                },
                shadow("a", 1, 1),
            )),
            TextInputPush::Enqueued
        );
        let selection = Utf16Selection::new(1, 1);
        assert_eq!(
            mailbox.push(command(
                1,
                3,
                TextInputOp::SetSelection { selection },
                TextInputShadow {
                    text: "a".to_string(),
                    selection,
                    composing: None,
                },
            )),
            TextInputPush::Enqueued
        );
        assert_eq!(mailbox.len(), 3);
    }

    #[test]
    fn mailbox_keeps_queued_critical_when_empty_composing_text_is_legal() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(mailbox.push(commit(1, 1, "hello")), TextInputPush::Enqueued);
        let empty_composing = command(
            1,
            2,
            TextInputOp::SetComposingText {
                text: String::new(),
            },
            TextInputShadow {
                text: "hello".to_string(),
                selection: Utf16Selection::new(5, 5),
                composing: None,
            },
        );
        assert_eq!(mailbox.push(empty_composing), TextInputPush::Enqueued);
        assert_eq!(mailbox.len(), 2);
        let first = mailbox.pop().expect("comando crítico previo");
        match first {
            TextInputEvent::Command { seq, op, .. } => {
                assert_eq!(seq, 1);
                assert!(op.is_critical());
            }
            TextInputEvent::EndSession { .. } => panic!("se esperaba comando"),
        }
    }

    #[test]
    fn ime_state_only_classifier_is_exhaustive_and_conservative() {
        let selection = Utf16Selection::new(1, 1);
        let state_only = [
            TextInputOp::SetSelection { selection },
            TextInputOp::SetComposingRegion {
                range: Utf16Range::new(0, 1),
            },
            TextInputOp::FinishComposing,
            TextInputOp::SetComposingText {
                text: String::new(),
            },
        ];
        for op in state_only {
            assert!(
                op.is_ime_state_only_while_pending(),
                "debe sobrevivir al pending: {op:?}"
            );
        }

        let mutating = [
            TextInputOp::SetComposingText {
                text: "a".to_string(),
            },
            TextInputOp::CommitText {
                text: String::new(),
            },
            TextInputOp::CommitText {
                text: "a".to_string(),
            },
            TextInputOp::DeleteSurrounding {
                before: 0,
                after: 0,
                code_points: false,
            },
        ];
        for op in mutating {
            assert!(
                !op.is_ime_state_only_while_pending(),
                "una edición real no puede ignorarse: {op:?}"
            );
        }

        for action in [
            TextInputAction::None,
            TextInputAction::Done,
            TextInputAction::Next,
            TextInputAction::Go,
            TextInputAction::Search,
            TextInputAction::Send,
        ] {
            let op = TextInputOp::PerformEditorAction { action };
            assert!(
                !op.is_ime_state_only_while_pending(),
                "PerformEditorAction({action:?}) representa una acción real"
            );
        }
    }

    #[test]
    fn mailbox_accepts_clamped_selection_and_region_requests() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let selection_request = Utf16Selection::new(0, 10);
        let selection_result = Utf16Selection::new(0, 5);
        assert_eq!(
            mailbox.push(command(
                1,
                1,
                TextInputOp::SetSelection {
                    selection: selection_request,
                },
                TextInputShadow {
                    text: "hello".to_string(),
                    selection: selection_result,
                    composing: None,
                },
            )),
            TextInputPush::Enqueued
        );
        let region_request = Utf16Range::new(1, 9);
        let region_result = Utf16Range::new(1, 3);
        assert_eq!(
            mailbox.push(command(
                1,
                2,
                TextInputOp::SetComposingRegion {
                    range: region_request,
                },
                TextInputShadow {
                    text: "hello".to_string(),
                    selection: Utf16Selection::new(5, 5),
                    composing: Some(region_result),
                },
            )),
            TextInputPush::Enqueued
        );
        assert_eq!(mailbox.len(), 2);
    }

    #[test]
    fn mailbox_overflow_invalidates_and_clears() {
        let mut mailbox = TextInputMailbox::new(4, MAILBOX_EVENT_OVERHEAD_BYTES + 8);
        assert_eq!(
            mailbox.push(commit(1, 1, "abcdef")),
            TextInputPush::SessionInvalidated
        );
        assert!(mailbox.is_empty());
        assert_eq!(mailbox.bytes(), 0);
        assert_eq!(
            mailbox.state(),
            TextInputMailboxState::SessionInvalidated(SessionId::new(1))
        );
        assert_eq!(
            mailbox.push(commit(1, 2, "a")),
            TextInputPush::SessionInvalidated
        );
        assert_eq!(
            mailbox.push(commit(0, 1, "a")),
            TextInputPush::StaleSession,
            "un ID retirado/inferior no se reabre"
        );
        assert_eq!(
            mailbox.push(commit(2, 1, "a")),
            TextInputPush::Enqueued,
            "una sesión nueva con ID mayor puede abrirse"
        );
    }

    #[test]
    fn mailbox_reset_reopens_after_invalidation() {
        let mut mailbox = TextInputMailbox::new(1, MAILBOX_EVENT_OVERHEAD_BYTES + 2);
        assert_eq!(
            mailbox.push(commit(1, 1, "abc")),
            TextInputPush::SessionInvalidated
        );
        // Reset con el MISMO ID es recuperación explícita de test/resync; el
        // core debe usar un ID NUEVO mayor que el retirado.
        mailbox.reset(SessionId::new(1));
        assert_eq!(
            mailbox.state(),
            TextInputMailboxState::Open(SessionId::new(1))
        );
        assert_eq!(mailbox.push(commit(1, 1, "a")), TextInputPush::Enqueued);
    }

    #[test]
    fn reset_retires_previous_open_session_even_to_lower_id() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(mailbox.push(commit(7, 1, "a")), TextInputPush::Enqueued);
        mailbox.reset(SessionId::new(3));
        assert_eq!(
            mailbox.state(),
            TextInputMailboxState::Open(SessionId::new(3))
        );
        assert_eq!(mailbox.bytes(), 0);
        assert_eq!(
            mailbox.push(end_session(3, EndReason::FocusLost)),
            TextInputPush::Enqueued
        );
        assert!(mailbox.pop().is_some());
        assert_eq!(mailbox.state(), TextInputMailboxState::Idle);
        assert_eq!(
            mailbox.push(commit(7, 1, "late")),
            TextInputPush::StaleSession,
            "reset a ID menor debe retirar el ID previo"
        );
    }

    #[test]
    fn reset_retires_previous_closing_session_before_cancelling_queue() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(mailbox.push(commit(7, 1, "a")), TextInputPush::Enqueued);
        assert_eq!(
            mailbox.push(end_session(7, EndReason::FocusLost)),
            TextInputPush::Enqueued
        );
        mailbox.reset(SessionId::new(3));
        assert_eq!(
            mailbox.state(),
            TextInputMailboxState::Open(SessionId::new(3))
        );
        assert_eq!(
            mailbox.push(end_session(3, EndReason::FocusLost)),
            TextInputPush::Enqueued
        );
        assert!(mailbox.pop().is_some());
        assert_eq!(mailbox.state(), TextInputMailboxState::Idle);
        assert_eq!(
            mailbox.push(commit(7, 1, "late")),
            TextInputPush::StaleSession,
            "el EndSession encolado del ID previo también lo retira"
        );
    }

    #[test]
    fn mailbox_capacity_invalidates_and_clears() {
        let mut mailbox = TextInputMailbox::new(1, DEFAULT_MAILBOX_BYTE_BUDGET);
        assert_eq!(mailbox.push(commit(1, 1, "a")), TextInputPush::Enqueued);
        assert_eq!(
            mailbox.push(commit(1, 2, "b")),
            TextInputPush::SessionInvalidated
        );
        assert!(mailbox.is_empty());
    }

    #[test]
    fn mailbox_retires_closed_ids_after_end_session_drains() {
        let mut mailbox = TextInputMailbox::with_defaults();
        assert_eq!(
            mailbox.push(end_session(3, EndReason::FocusLost)),
            TextInputPush::Enqueued
        );
        assert!(mailbox.pop().is_some());
        assert_eq!(mailbox.state(), TextInputMailboxState::Idle);
        assert_eq!(
            mailbox.push(commit(3, 1, "a")),
            TextInputPush::StaleSession,
            "callback tardío del ID cerrado"
        );
        assert_eq!(
            mailbox.push(end_session(3, EndReason::Cancelled)),
            TextInputPush::StaleSession
        );
        assert_eq!(mailbox.push(commit(2, 1, "a")), TextInputPush::StaleSession);
        assert_eq!(mailbox.push(commit(4, 1, "a")), TextInputPush::Enqueued);
    }

    #[test]
    fn mailbox_zero_limits_invalidate_without_panic() {
        let mut capacity_zero = TextInputMailbox::new(0, DEFAULT_MAILBOX_BYTE_BUDGET);
        assert_eq!(
            capacity_zero.push(commit(1, 1, "a")),
            TextInputPush::SessionInvalidated
        );
        assert_eq!(capacity_zero.bytes(), 0);
        assert!(capacity_zero.is_empty());

        let mut budget_zero = TextInputMailbox::new(1, 0);
        assert_eq!(
            budget_zero.push(commit(1, 1, "a")),
            TextInputPush::SessionInvalidated
        );
        assert_eq!(budget_zero.bytes(), 0);
        assert!(budget_zero.is_empty());
    }

    #[test]
    fn mailbox_rejects_oversized_text_payload() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let huge = "x".repeat(MAX_TEXT_BYTES + 1);
        let event = command(
            1,
            1,
            TextInputOp::CommitText {
                text: "x".to_string(),
            },
            shadow(&huge, 0, 0),
        );
        assert_eq!(mailbox.push(event), TextInputPush::ResyncRequired);
        assert_eq!(
            mailbox.state(),
            TextInputMailboxState::SessionInvalidated(SessionId::new(1))
        );
    }

    #[test]
    fn mailbox_rejects_invalid_shadow_boundary() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let selection = Utf16Selection::new(0, 1);
        let event = command(
            1,
            1,
            TextInputOp::SetSelection { selection },
            TextInputShadow {
                text: "😀".to_string(),
                selection,
                composing: None,
            },
        );
        assert_eq!(mailbox.push(event), TextInputPush::ResyncRequired);
        assert!(mailbox.is_empty());
    }

    #[test]
    fn snapshot_rejects_stale_ack_and_revision_for_reseed() {
        let snapshot = TextInputSnapshot {
            protocol: PROTOCOL_VERSION,
            session: SessionId::new(1),
            revision: Revision::new(3),
            ack_seq: 4,
            editor: TextInputEditorSnapshot {
                text: String::new(),
                selection: Utf16Selection::new(0, 0),
                composing: None,
                kind: TextInputKind::SingleLine,
                keyboard: KeyboardType::Text,
                action: TextInputAction::None,
                cursor_rect: None,
            },
        };
        assert!(snapshot.is_protocol_compatible());
        assert!(snapshot.is_stale_against(5, Revision::new(3)));
        assert!(snapshot.is_stale_against(4, Revision::new(4)));
        assert!(!snapshot.is_stale_against(4, Revision::new(3)));
        assert_eq!(normalize_ack(9, 5), None);
        assert_eq!(normalize_ack(4, 5), Some(4));
        assert!(snapshot.validate_ack(5));
        assert!(!snapshot.validate_ack(3));
        assert!(ack_covers(5, 5));
    }

    #[test]
    fn keyboard_type_defaults_to_text() {
        assert_eq!(KeyboardType::default(), KeyboardType::Text);
    }

    #[test]
    fn input_filter_digits_rejects_letters() {
        assert_eq!(
            InputFilter::Digits.filter_insertion("", (0, 0), "a1b2"),
            "12"
        );
        assert_eq!(
            InputFilter::Digits.filter_insertion("", (0, 0), "teléfono"),
            ""
        );
    }

    #[test]
    fn input_filter_decimal_accepts_valid_values_and_rejects_duplicates() {
        let filter = InputFilter::Decimal;
        assert_eq!(filter.filter_insertion("", (0, 0), "12.5"), "12.5");
        assert_eq!(filter.filter_insertion("", (0, 0), "-3,2"), "-3,2");
        assert_eq!(filter.filter_insertion("12.5", (4, 4), "6"), "6");
        assert_eq!(
            filter.filter_insertion("12.5", (4, 4), "."),
            "",
            "un segundo separador se descarta"
        );
        assert_eq!(
            filter.filter_insertion("12", (2, 2), "."),
            ".",
            "el primero sí se acepta"
        );
        assert_eq!(
            filter.filter_insertion("3", (1, 1), "-"),
            "",
            "'-' fuera del inicio se descarta"
        );
        assert_eq!(
            filter.filter_insertion("", (0, 0), "--3"),
            "-3",
            "solo un '-' inicial"
        );
        assert_eq!(
            filter.filter_insertion("12.5", (0, 4), "-3,2"),
            "-3,2",
            "reemplazar la selección usa el mismo filtro"
        );
    }

    #[test]
    fn editor_snapshot_validation_rejects_invalid_fields() {
        let valid = TextInputEditorSnapshot {
            text: "hello".to_string(),
            selection: Utf16Selection::new(3, 1),
            composing: Some(Utf16Range::new(1, 3)),
            kind: TextInputKind::SingleLine,
            keyboard: KeyboardType::Text,
            action: TextInputAction::None,
            cursor_rect: Some(TextRect::new(1.0, 2.0, 3.0, 4.0)),
        };
        assert!(validate_editor_snapshot(&valid), "dirección inversa válida");

        let mut invalid_selection = valid.clone();
        invalid_selection.selection = Utf16Selection::new(0, 6);
        assert!(!validate_editor_snapshot(&invalid_selection));

        let mut invalid_composing = valid.clone();
        invalid_composing.composing = Some(Utf16Range::new(1, 6));
        assert!(!validate_editor_snapshot(&invalid_composing));

        let mut invalid_rect = valid.clone();
        invalid_rect.cursor_rect = Some(TextRect::new(f32::NAN, 0.0, 1.0, 1.0));
        assert!(!validate_editor_snapshot(&invalid_rect));

        invalid_rect.cursor_rect = Some(TextRect::new(0.0, 0.0, -1.0, 1.0));
        assert!(!validate_editor_snapshot(&invalid_rect));

        let snapshot = TextInputSnapshot {
            protocol: PROTOCOL_VERSION,
            session: SessionId::new(1),
            revision: Revision::new(1),
            ack_seq: 0,
            editor: valid.clone(),
        };
        assert!(snapshot.validate());
        let mut bad_protocol = snapshot.clone();
        bad_protocol.protocol = 0;
        assert!(!bad_protocol.validate());

        let mut oversized = valid;
        oversized.text = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(!validate_editor_snapshot(&oversized));
    }

    #[test]
    fn registration_accepts_capturing_snapshot_and_apply_closures() {
        use std::cell::Cell;
        use std::rc::Rc;

        let snapshot_calls = Rc::new(Cell::new(0u32));
        let snapshot_calls_for_closure = Rc::clone(&snapshot_calls);
        let snapshot_fn: TextInputSnapshotFn = Box::new(move |_tree: &WidgetTree| {
            snapshot_calls_for_closure.set(snapshot_calls_for_closure.get() + 1);
            TextInputEditorSnapshot {
                text: "capturado".to_string(),
                selection: Utf16Selection::new(0, 0),
                composing: None,
                kind: TextInputKind::SingleLine,
                keyboard: KeyboardType::Text,
                action: TextInputAction::None,
                cursor_rect: None,
            }
        });

        let apply_calls = Rc::new(Cell::new(0u32));
        let apply_calls_for_closure = Rc::clone(&apply_calls);
        let apply_fn: TextInputApplyFn =
            Box::new(move |_tree: &mut WidgetTree, _event: &TextInputEvent| {
                apply_calls_for_closure.set(apply_calls_for_closure.get() + 1);
                Disposition::Applied {
                    repaint: true,
                    text_changed: false,
                }
            });

        let mut registration = TextInputRegistration::new(snapshot_fn, apply_fn);
        let mut tree = WidgetTree::new();
        let snapshot = registration.snapshot(&tree);
        assert_eq!(snapshot.text, "capturado");
        assert!(validate_editor_snapshot(&snapshot));
        assert_eq!(snapshot_calls.get(), 1);

        let event = TextInputEvent::EndSession {
            session: SessionId::new(7),
            reason: EndReason::FocusLost,
        };
        assert_eq!(
            registration.apply(&mut tree, &event),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(apply_calls.get(), 1);
    }

    #[test]
    fn editor_snapshot_preserves_reverse_utf16_selection() {
        let mut state = TextEditState::with_text("hello");
        state.set_selection(4, 2);
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.text, "hello");
        assert_eq!(snapshot.selection, Utf16Selection::new(4, 2));
        assert_eq!(snapshot.composing, None);
    }

    #[test]
    fn editor_snapshot_passes_kind_action_and_cursor_rect() {
        let state = TextEditState::with_text("abc");
        let rect = TextRect::new(1.0, 2.0, 3.0, 4.0);
        let snapshot = editor_snapshot_from_edit(
            &state,
            TextInputKind::MultiLine,
            KeyboardType::Email,
            TextInputAction::Send,
            Some(rect),
        )
        .expect("snapshot válido");
        assert_eq!(snapshot.kind, TextInputKind::MultiLine);
        assert_eq!(snapshot.keyboard, KeyboardType::Email);
        assert_eq!(snapshot.action, TextInputAction::Send);
        assert_eq!(snapshot.cursor_rect, Some(rect));
    }

    #[test]
    fn editor_snapshot_uses_raw_preedit_and_utf16_region() {
        let mut state = TextEditState::with_text("hello");
        let preedit = "😀\r\n".to_string();
        state.set_composition((1, 3), preedit.clone(), Some((0, 4)));
        state.set_selection(5, 5);
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.text, format!("h{preedit}lo"));
        assert!(snapshot.text.contains("\r\n"));
        assert_eq!(
            snapshot.composing,
            Some(Utf16Range::new(
                1,
                char_to_utf16(&snapshot.text, 4).unwrap()
            ))
        );

        let presentation = state.composition_presentation().unwrap();
        let (cursor_start, cursor_end) = presentation.cursor().expect("cursor IME");
        assert_eq!(
            snapshot.selection,
            Utf16Selection::new(
                char_to_utf16(&snapshot.text, cursor_start).unwrap(),
                char_to_utf16(&snapshot.text, cursor_end).unwrap(),
            )
        );
        assert_eq!(
            (cursor_start, cursor_end),
            (1, 2),
            "cursor en chars de presentación tras 😀"
        );
    }

    #[test]
    fn snapshot_fallback_keeps_confirmed_direction_without_preedit_cursor() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "XY".to_string(), None);
        state.set_selection(3, 1);
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.selection, Utf16Selection::new(3, 1));
        assert_eq!(snapshot.text, "hXYlo");
    }

    #[test]
    fn editor_snapshot_uses_composition_cursor_as_source_of_truth() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((5, 5), "に".to_string(), Some((0, 3)));
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.text, "helloに");
        assert_eq!(snapshot.composing, Some(Utf16Range::new(5, 6)));
        assert_eq!(snapshot.selection, Utf16Selection::new(5, 6));

        state.set_composition((5, 5), "に".to_string(), Some((3, 3)));
        let snapshot = editor_snapshot(&state);
        assert_eq!(
            snapshot.selection,
            Utf16Selection::new(6, 6),
            "cursor final se colapsa"
        );

        state.set_composition((5, 5), "😀".to_string(), Some((4, 4)));
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.text, "hello😀");
        assert_eq!(snapshot.composing, Some(Utf16Range::new(5, 7)));
        assert_eq!(snapshot.selection, Utf16Selection::new(7, 7));
    }

    #[test]
    fn set_composing_text_interior_cursor_uses_preedit_cursor() {
        let mut state = TextEditState::with_text("ab");
        state.set_cursor_at_char(1);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: "にほ".to_string(),
            },
            &shadow_with_composing("aにほb", 2, 2, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "ab");
        assert_eq!(state.composition_range(), Some((1, 1)));
        assert_eq!(
            state.preedit().and_then(|preedit| preedit.cursor),
            Some((3, 3))
        );
        assert_eq!(editor_snapshot(&state).selection, Utf16Selection::new(2, 2));
    }

    #[test]
    fn set_composing_region_interior_cursor_uses_preedit_cursor() {
        let mut state = TextEditState::with_text("aにほb");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 3),
            },
            &shadow_with_composing("aにほb", 2, 2, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "aにほb");
        assert_eq!(state.composition_range(), Some((1, 3)));
        assert_eq!(
            state.preedit().and_then(|preedit| preedit.cursor),
            Some((3, 3))
        );
        assert_eq!(editor_snapshot(&state).selection, Utf16Selection::new(2, 2));
    }

    #[test]
    fn reverse_selection_inside_preedit_is_not_silently_reordered() {
        let mut state = TextEditState::with_text("ab");
        state.set_composition((1, 1), "にほ".to_string(), None);
        let before_text = state.text().to_string();
        let before_composition = state.composition_range();
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: Utf16Selection::new(3, 1),
            },
            &shadow_with_composing("aにほb", 3, 1, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
    }

    #[test]
    fn mixed_selection_inside_outside_preedit_is_irreducible() {
        let mut state = TextEditState::with_text("ab");
        state.set_composition((1, 1), "にほ".to_string(), None);
        let before = state.text().to_string();
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: Utf16Selection::new(2, 4),
            },
            &shadow_with_composing("aにほb", 2, 4, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before);
        assert_eq!(state.composition_range(), Some((1, 1)));
    }

    #[test]
    fn empty_composition_snapshot_has_collapsed_region() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((1, 2), String::new(), None);
        state.set_selection(2, 2);
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.text, "ac");
        assert_eq!(snapshot.composing, Some(Utf16Range::new(1, 1)));
        assert_eq!(snapshot.selection, Utf16Selection::new(1, 1));
    }

    #[test]
    fn empty_composing_region_with_none_shadow_clears_span() {
        let mut state = TextEditState::with_text("hello");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 1),
            },
            &shadow("hello", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        assert_eq!(state.composition_range(), None);
        assert!(state.preedit().is_none());
        assert_eq!(state.cursor(), 1);
    }

    #[test]
    fn apply_composing_region_does_not_insert_text() {
        let mut state = TextEditState::with_text("hello");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 3),
            },
            &shadow_with_composing("hello", 3, 3, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        assert_eq!(state.composition_range(), Some((1, 3)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("el")
        );
        state.commit_preedit("el".to_string());
        assert_eq!(state.text(), "hello", "el commit no duplica el texto");
    }

    #[test]
    fn apply_commit_normalizes_newlines_once() {
        let mut single = TextEditState::with_text("ab");
        let outcome = apply_text_input_op(
            &mut single,
            &TextInputOp::CommitText {
                text: "\r\n".to_string(),
            },
            &shadow("ab\r\n", 4, 4),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(single.text(), "ab  ");

        let mut multi = TextEditState::with_text_multiline("a");
        let outcome = apply_text_input_op(
            &mut multi,
            &TextInputOp::CommitText {
                text: "\r\n".to_string(),
            },
            &shadow("a\r\n", 3, 3),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(multi.text(), "a\n");
        assert_eq!(multi.text().matches('\n').count(), 1);

        let mut multi_start = TextEditState::with_text_multiline("a");
        let outcome = apply_text_input_op(
            &mut multi_start,
            &TextInputOp::CommitText {
                text: "\r\n".to_string(),
            },
            &shadow("a\r\n", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(multi_start.text(), "a\n");
        assert_eq!(multi_start.cursor(), 1);
    }

    #[test]
    fn commit_without_composition_replaces_selection_once() {
        let mut state = TextEditState::with_text("abc");
        state.set_selection(1, 2);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::CommitText {
                text: "Z".to_string(),
            },
            &shadow("aZc", 2, 2),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "aZc");
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
    }

    #[test]
    fn finish_composing_explicit_empty_and_legacy_are_distinct() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "X".to_string(), None);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::FinishComposing,
            &shadow("hXlo", 2, 2),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hXlo");
        assert!(state.preedit().is_none());

        let mut empty = TextEditState::with_text("hello");
        empty.set_composition((1, 3), String::new(), None);
        let outcome = apply_text_input_op(
            &mut empty,
            &TextInputOp::FinishComposing,
            &shadow("hlo", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(
            empty.text(),
            "hlo",
            "rango explícito vacío se materializa y borra una vez"
        );
        assert!(empty.preedit().is_none());

        let mut legacy = TextEditState::with_text("hello");
        legacy.set_preedit(String::new(), None);
        let outcome = apply_text_input_op(
            &mut legacy,
            &TextInputOp::FinishComposing,
            &shadow("hello", 5, 5),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(legacy.text(), "hello");
        assert!(legacy.preedit().is_none());

        let mut legacy_selection = TextEditState::with_text("abc");
        legacy_selection.set_selection(1, 2);
        legacy_selection.set_preedit(String::new(), None);
        let outcome = apply_text_input_op(
            &mut legacy_selection,
            &TextInputOp::FinishComposing,
            &shadow("ac", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(legacy_selection.text(), "ac");
        assert!(legacy_selection.preedit().is_none());

        let mut crlf = TextEditState::new_multiline();
        crlf.insert_str("a");
        crlf.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let outcome = apply_text_input_op(
            &mut crlf,
            &TextInputOp::FinishComposing,
            &shadow("a\r\n", 3, 3),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(crlf.text(), "a\n");
        assert_eq!(crlf.cursor(), 2);
        assert!(crlf.preedit().is_none());
    }

    #[test]
    fn set_composing_region_over_other_preedit_resyncs_without_mutation() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "X".to_string(), None);
        let before_text = state.text().to_string();
        let before_composition = state.composition_range();
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(0, 2),
            },
            &shadow_with_composing("hXlo", 1, 1, Some(Utf16Range::new(0, 2))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
    }

    #[test]
    fn set_composing_region_materialized_text_moves_span() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "el".to_string(), None);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(3, 5),
            },
            &shadow_with_composing("hello", 5, 5, Some(Utf16Range::new(3, 5))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        assert_eq!(state.composition_range(), Some((3, 5)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("lo")
        );
        state.commit_preedit("lo".to_string());
        assert_eq!(state.text(), "hello");
    }

    #[test]
    fn set_composing_text_uses_explicit_range_with_repeated_text() {
        let mut state = TextEditState::with_text("aaa");
        state.set_composition((1, 2), "a".to_string(), None);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: "X".to_string(),
            },
            &shadow_with_composing("aXa", 2, 2, Some(Utf16Range::new(1, 2))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "aaa", "el confirmed no cambia");
        assert_eq!(
            editor_snapshot(&state).text,
            "aXa",
            "la presentación injerta el preedit"
        );
        assert_eq!(state.composition_range(), Some((1, 2)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("X")
        );
    }

    #[test]
    fn empty_composing_text_replaces_selection_once() {
        let mut state = TextEditState::with_text("abc");
        state.set_selection(1, 2);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: String::new(),
            },
            &shadow("ac", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "ac");
        assert_eq!(state.selection(), None);
        assert!(state.preedit().is_none());
    }

    #[test]
    fn delete_surrounding_uses_prestate_utf16_and_graphemes() {
        let mut state = TextEditState::with_text("hello");
        state.set_cursor_at_char(2);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 1,
                code_points: false,
            },
            &shadow("hlo", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hlo");

        let mut emoji = TextEditState::with_text("a😀b");
        emoji.set_cursor_at_char(2);
        let outcome = apply_text_input_op(
            &mut emoji,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: true,
            },
            &shadow("ab", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(emoji.text(), "ab");

        let family = "👨\u{200D}👩\u{200D}👧\u{200D}👦";
        let text = format!("a{family}b");
        let mut zwj = TextEditState::with_text(&text);
        zwj.set_cursor_at_char(1 + family.chars().count());
        let family_units = utf16_len(family).unwrap();
        let shadow_text = format!("a{}b", &family[..family.len() - 4]);
        let outcome = apply_text_input_op(
            &mut zwj,
            &TextInputOp::DeleteSurrounding {
                before: 2,
                after: 0,
                code_points: false,
            },
            &shadow(&shadow_text, 1 + family_units - 2, 1 + family_units - 2),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            },
            "el borrado UTF-16 se expande al grafema ZWJ"
        );
        assert_eq!(zwj.text(), "ab");

        let ri = "🇪🇸";
        let mut regional = TextEditState::with_text(ri);
        regional.set_cursor_at_char(2);
        let outcome = apply_text_input_op(
            &mut regional,
            &TextInputOp::DeleteSurrounding {
                before: 2,
                after: 0,
                code_points: false,
            },
            &shadow(&ri[..ri.len() - 4], 2, 2),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            },
            "RI se expande al grafema completo"
        );
        assert_eq!(regional.text(), "");
    }

    #[test]
    fn delete_inside_preedit_preserves_span_and_updates_preedit() {
        let mut state = TextEditState::with_text("ab");
        state.set_composition((1, 1), "にほ".to_string(), Some((6, 6)));
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow_with_composing("aにb", 2, 2, Some(Utf16Range::new(1, 2))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "ab");
        assert_eq!(state.composition_range(), Some((1, 1)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("に")
        );
        assert_eq!(
            state.preedit().and_then(|preedit| preedit.cursor),
            Some((3, 3))
        );
        assert_eq!(editor_snapshot(&state).selection, Utf16Selection::new(2, 2));
    }

    #[test]
    fn delete_crossing_preedit_and_confirmed_updates_both() {
        let mut state = TextEditState::with_text("ab");
        state.set_composition((1, 1), "にほ".to_string(), Some((6, 6)));
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 1,
                code_points: false,
            },
            &shadow_with_composing("aに", 2, 2, Some(Utf16Range::new(1, 2))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "a");
        assert_eq!(state.composition_range(), Some((1, 1)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("に")
        );
    }

    #[test]
    fn delete_surrounding_with_composition_preserves_or_materializes() {
        // Caso A: borrado fuera del span; la composición se conserva.
        let mut preserved = TextEditState::with_text("hello");
        preserved.set_composition((1, 3), "el".to_string(), None);
        preserved.set_cursor_at_char(5);
        let outcome = apply_text_input_op(
            &mut preserved,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow_with_composing("hell", 4, 4, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(preserved.text(), "hell");
        assert_eq!(preserved.composition_range(), Some((1, 3)));
        assert_eq!(
            preserved.preedit().map(|preedit| preedit.text.as_str()),
            Some("el")
        );

        // Caso B: el shadow suelta el span; se materializa el preedit antes
        // de borrar y NO se pierde su texto.
        let mut materialized = TextEditState::with_text("hello");
        materialized.set_composition((5, 5), "X".to_string(), None);
        materialized.set_cursor_at_char(5);
        let outcome = apply_text_input_op(
            &mut materialized,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow("hellX", 4, 4),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(materialized.text(), "hellX");
        assert!(materialized.preedit().is_none());

        // Pérdida simple del preedit no se acepta como corrección.
        let mut lost = TextEditState::with_text("hello");
        lost.set_composition((5, 5), "X".to_string(), None);
        lost.set_cursor_at_char(5);
        let before = lost.text().to_string();
        let outcome = apply_text_input_op(
            &mut lost,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow("hell", 4, 4),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(lost.text(), before);
        assert!(lost.preedit().is_some());

        // Intersección con preedit: el camino de materialización permite
        // representarla cuando el shadow suelta el span.
        let mut intersecting = TextEditState::with_text("hello");
        intersecting.set_composition((1, 3), "X".to_string(), None);
        intersecting.set_cursor_at_char(2);
        let outcome = apply_text_input_op(
            &mut intersecting,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow("hlo", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(intersecting.text(), "hlo");
        assert!(intersecting.preedit().is_none());
    }

    #[test]
    fn delete_materializes_normalized_preedit_crlf() {
        let mut multiline = TextEditState::new_multiline();
        multiline.insert_str("a");
        multiline.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let outcome = apply_text_input_op(
            &mut multiline,
            &TextInputOp::DeleteSurrounding {
                before: 2,
                after: 0,
                code_points: false,
            },
            &shadow("a", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(multiline.text(), "a");
        assert!(multiline.preedit().is_none());

        let mut single = TextEditState::new();
        single.insert_str("a");
        single.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let outcome = apply_text_input_op(
            &mut single,
            &TextInputOp::DeleteSurrounding {
                before: 2,
                after: 0,
                code_points: false,
            },
            &shadow("a", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(single.text(), "a");
        assert!(single.preedit().is_none());
    }

    #[test]
    fn delete_materialized_suffix_uses_replaced_start_not_end() {
        let mut state = TextEditState::with_text("abcdef");
        state.set_cursor_at_char(6);
        state.set_composition((1, 3), "bc".to_string(), None);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow("abcde", 5, 5),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "abcde");
        assert_eq!(state.cursor(), 5);
        assert_eq!(state.selection(), None);

        let mut crossing = TextEditState::with_text("abcdef");
        crossing.set_cursor_at_char(3);
        crossing.set_composition((1, 3), "bc".to_string(), None);
        let outcome = apply_text_input_op(
            &mut crossing,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 1,
                code_points: false,
            },
            &shadow("abef", 2, 2),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(crossing.text(), "abef");
        assert_eq!(crossing.cursor(), 2);
    }

    #[test]
    fn delete_outside_preedit_keeps_raw_crlf_until_finish() {
        let mut state = TextEditState::new_multiline();
        state.insert_str("ab");
        state.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 0,
                after: 1,
                code_points: false,
            },
            &shadow_with_composing("a\r\n", 3, 3, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "a");
        assert_eq!(state.composition_range(), Some((1, 1)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("\r\n"),
            "el preedit conserva el RAW hasta finish"
        );
    }

    #[test]
    fn empty_region_crlf_selection_interior_resyncs_without_mutation() {
        let mut state = TextEditState::new_multiline();
        state.insert_str("a");
        state.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let before_text = state.text().to_string();
        let before_composition = state.composition_range();
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 1),
            },
            &shadow("a\r\n", 2, 2),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("\r\n")
        );
    }

    #[test]
    fn composing_region_rejects_out_of_bounds_and_surrogate_payload() {
        let mut state = TextEditState::with_text("hello");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 99),
            },
            &shadow_with_composing("hello", 0, 0, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), "hello");

        let mut surrogate = TextEditState::with_text("😀");
        let outcome = apply_text_input_op(
            &mut surrogate,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 1),
            },
            &shadow_with_composing("😀", 0, 0, Some(Utf16Range::new(0, 2))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(surrogate.text(), "😀");
    }

    #[test]
    fn delete_partial_crlf_inside_preedit_expands_grapheme_span() {
        let mut state = TextEditState::new_multiline();
        state.insert_str("a");
        state.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow_with_composing("a", 1, 1, Some(Utf16Range::new(1, 1))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "a");
        assert_eq!(state.composition_range(), Some((1, 1)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("")
        );
    }

    #[test]
    fn empty_region_materializes_normalized_preedit_crlf() {
        let mut state = TextEditState::new_multiline();
        state.insert_str("a");
        state.set_composition((1, 1), "\r\n".to_string(), Some((2, 2)));
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 1),
            },
            &shadow("a\r\n", 1, 1),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "a\n");
        assert_eq!(state.cursor(), 1);
        assert!(state.preedit().is_none());
    }

    #[test]
    fn delete_grapheme_expansion_preserves_preedit_span() {
        let mut state = TextEditState::with_text("e\u{301}");
        state.set_cursor_at_char(2);
        state.set_composition((2, 2), "X".to_string(), None);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 0,
                code_points: false,
            },
            &shadow_with_composing("X", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "");
        assert_eq!(state.composition_range(), Some((0, 0)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("X")
        );
        assert_eq!(editor_snapshot(&state).text, "X");
    }

    #[test]
    fn delete_grapheme_expansion_accepts_raw_shadow_as_corrective() {
        let mut state = TextEditState::with_text("e\u{301}b");
        state.set_cursor_at_char(0);
        state.set_composition((0, 0), "X".to_string(), Some((1, 1)));
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 0,
                after: 1,
                code_points: false,
            },
            &shadow_with_composing("X\u{301}b", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "b");
        assert_eq!(state.composition_range(), Some((0, 0)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("X")
        );
        let snapshot = editor_snapshot(&state);
        assert_eq!(snapshot.text, "Xb");
        assert_eq!(snapshot.selection, Utf16Selection::new(1, 1));
    }

    #[test]
    fn delete_surrounding_merges_ranges_absorbed_by_grapheme() {
        let mut state = TextEditState::with_text("e\u{301}");
        state.set_cursor_at_char(1);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::DeleteSurrounding {
                before: 1,
                after: 1,
                code_points: false,
            },
            &shadow("", 0, 0),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "");
    }

    #[test]
    fn invalid_shadow_does_not_mutate_state() {
        let mut state = TextEditState::with_text("abc");
        let before_text = state.text().to_string();
        let before_selection = state.anchored_selection();
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: Utf16Selection::new(0, 1),
            },
            &TextInputShadow {
                text: "😀".to_string(),
                selection: Utf16Selection::new(0, 1),
                composing: None,
            },
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.anchored_selection(), before_selection);

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: Utf16Selection::new(0, 0),
            },
            &shadow("abcd", 0, 0),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
    }

    #[test]
    fn set_selection_inside_preedit_uses_preedit_cursor() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "XY".to_string(), None);
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: Utf16Selection::new(2, 2),
            },
            &shadow_with_composing("hXYlo", 2, 2, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        assert_eq!(state.composition_range(), Some((1, 3)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("XY")
        );
        assert_eq!(
            state.preedit().and_then(|preedit| preedit.cursor),
            Some((1, 1)),
            "selección interior se representa con cursor de preedit"
        );
        assert_eq!(editor_snapshot(&state).selection, Utf16Selection::new(2, 2));
    }

    #[test]
    fn perform_editor_action_is_typed_without_mutation() {
        let mut state = TextEditState::with_text("abc");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::PerformEditorAction {
                action: TextInputAction::Search,
            },
            &shadow("abc", 3, 3),
        );
        assert_eq!(outcome, ApplyOutcome::EditorAction(TextInputAction::Search));
        assert_eq!(state.text(), "abc");
        assert_eq!(state.cursor(), 3);
    }

    #[test]
    fn sequence_composing_selection_commit() {
        let mut state = TextEditState::with_text("hello");
        assert_eq!(
            apply_text_input_op(
                &mut state,
                &TextInputOp::SetComposingRegion {
                    range: Utf16Range::new(1, 3),
                },
                &shadow_with_composing("hello", 3, 3, Some(Utf16Range::new(1, 3))),
            ),
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(
            apply_text_input_op(
                &mut state,
                &TextInputOp::SetSelection {
                    selection: Utf16Selection::new(0, 0),
                },
                &shadow_with_composing("hello", 0, 0, Some(Utf16Range::new(1, 3))),
            ),
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(
            apply_text_input_op(
                &mut state,
                &TextInputOp::CommitText {
                    text: "Z".to_string(),
                },
                &shadow("hZlo", 2, 2),
            ),
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hZlo");
        assert_eq!(state.selection(), None);
        assert_eq!(state.cursor(), 2);
    }

    fn snapshot_bounded(state: &TextEditState) -> TextInputEditorSnapshot {
        let snapshot = editor_snapshot(state);
        assert!(
            validate_editor_snapshot(&snapshot),
            "snapshot debe validar: {snapshot:?}"
        );
        if let Some(composing) = snapshot.composing {
            let len = utf16_len(&snapshot.text).expect("texto dentro del límite");
            assert!(
                composing.start <= composing.end,
                "región composing invertida: {composing:?}"
            );
            assert!(
                composing.end <= len,
                "región composing fuera del texto: {composing:?} len {len}"
            );
        }
        snapshot
    }

    #[test]
    fn whole_field_composing_region_underlines_without_gaining_chars() {
        // Reproducción de la observación del emulador "todo el campo
        // subrayado": si Java pide `setComposingRegion` sobre el campo entero,
        // el snapshot lo refleja tal cual. El motor no debe EXPANDIR ni
        // contraer esa región ni tocar el texto confirmado.
        let mut state = TextEditState::with_text("abc");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(0, 3),
            },
            &shadow_with_composing("abc", 3, 3, Some(Utf16Range::new(0, 3))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "abc", "el texto confirmado no cambia");
        assert_eq!(state.composition_range(), Some((0, 3)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("abc")
        );
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, "abc", "sin duplicar el texto");
        assert_eq!(snapshot.composing, Some(Utf16Range::new(0, 3)));
        assert_eq!(snapshot.selection, Utf16Selection::new(3, 3));

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::FinishComposing,
            &shadow("abc", 3, 3),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "abc", "el finish no duplica el campo");
        assert!(state.preedit().is_none());
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, "abc");
        assert_eq!(snapshot.composing, None);
        assert_eq!(snapshot.selection, Utf16Selection::new(3, 3));
    }

    #[test]
    fn wide_preedit_grows_and_shrinks_without_losing_confirmed_text() {
        let mut state = TextEditState::new();
        let final_text = "にほん語😀";
        let steps = ["に", "にほ", "にほん", "にほ", final_text];
        for (index, text) in steps.into_iter().enumerate() {
            let len = utf16_len(text).expect("texto dentro del límite");
            let outcome = apply_text_input_op(
                &mut state,
                &TextInputOp::SetComposingText {
                    text: text.to_string(),
                },
                &shadow_with_composing(text, len, len, Some(Utf16Range::new(0, len))),
            );
            assert_eq!(
                outcome,
                ApplyOutcome::Applied {
                    text_changed: false,
                    composing_changed: true,
                    repaint: true,
                },
                "paso {index} de composición"
            );
            assert_eq!(state.text(), "", "el preedit no toca el confirmado");
            let snapshot = snapshot_bounded(&state);
            assert_eq!(snapshot.text, text);
            assert_eq!(snapshot.composing, Some(Utf16Range::new(0, len)));
            assert_eq!(snapshot.selection, Utf16Selection::new(len, len));
        }

        let final_utf16 = utf16_len(final_text).expect("texto dentro del límite");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::FinishComposing,
            &shadow(final_text, final_utf16, final_utf16),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), final_text);
        assert_eq!(
            state.text().chars().count(),
            final_text.chars().count(),
            "ni pérdida ni duplicado"
        );
        assert_eq!(state.cursor(), final_text.chars().count());
        assert!(state.preedit().is_none());
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, final_text);
        assert_eq!(snapshot.composing, None);
        assert_eq!(
            snapshot.selection,
            Utf16Selection::new(final_utf16, final_utf16)
        );
    }

    #[test]
    fn partial_preedit_on_prefilled_field_underlines_only_the_preedit() {
        // Hipótesis "todo el campo subrayado": al componer sobre un campo con
        // texto confirmado, la región composing debe ser SOLO el preedit, no
        // el texto confirmado completo.
        let mut state = TextEditState::with_text("hola");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: "!".to_string(),
            },
            &shadow_with_composing("hola!", 5, 5, Some(Utf16Range::new(4, 5))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hola");
        assert_eq!(state.composition_range(), Some((4, 4)));
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, "hola!");
        assert_eq!(snapshot.composing, Some(Utf16Range::new(4, 5)));
        assert_eq!(snapshot.selection, Utf16Selection::new(5, 5));

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::CommitText {
                text: "!".to_string(),
            },
            &shadow("hola!", 5, 5),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hola!");
        assert_eq!(state.text().matches("hola").count(), 1);
        assert!(state.preedit().is_none());
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.composing, None);
        assert_eq!(snapshot.selection, Utf16Selection::new(5, 5));
    }

    #[test]
    fn set_selection_outside_wide_preedit_keeps_region_and_direction() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "XY".to_string(), None);
        // Shadow canónico: texto y región composing salen de la presentación
        // REAL del modelo (`presentation_parts`/snapshot); solo la selección es
        // el resultado que pide `SetSelection`. No se hardcodea el texto de
        // presentación.
        let baseline = snapshot_bounded(&state);
        let composing = baseline.composing.expect("preedit con región");
        assert!(!composing.is_empty(), "preedit no vacío");
        let text_len = utf16_len(&baseline.text).expect("texto dentro del límite");
        let inside = composing.start + composing.len() / 2;
        assert!(composing.contains(inside));

        // 1) Directa dentro del preedit: se representa con el cursor del IME.
        let shadow = TextInputShadow {
            text: baseline.text.clone(),
            selection: Utf16Selection::new(inside, inside),
            composing: baseline.composing,
        };
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: shadow.selection,
            },
            &shadow,
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        assert_eq!(state.composition_range(), Some((1, 3)));
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, baseline.text);
        assert_eq!(snapshot.composing, baseline.composing);
        assert_eq!(snapshot.selection, shadow.selection);

        // 2) Inversa con extremos FUERA del preedit: la dirección se conserva
        // y la región composing no cambia.
        let reverse = Utf16Selection::new(text_len, 0);
        let shadow = TextInputShadow {
            text: snapshot.text.clone(),
            selection: reverse,
            composing: snapshot.composing,
        };
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: shadow.selection,
            },
            &shadow,
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, baseline.text);
        assert_eq!(snapshot.composing, baseline.composing);
        assert_eq!(snapshot.selection, reverse);
        assert!(snapshot.selection.is_reverse());

        // 3) Directa fuera (tras el preedit), sin perder texto confirmado.
        let after = Utf16Selection::new(text_len, text_len);
        let shadow = TextInputShadow {
            text: snapshot.text.clone(),
            selection: after,
            composing: snapshot.composing,
        };
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: shadow.selection,
            },
            &shadow,
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: false,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hello");
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, baseline.text);
        assert_eq!(snapshot.composing, baseline.composing);
        assert_eq!(snapshot.selection, after);
    }

    #[test]
    fn divergent_selection_shadow_resyncs_without_mutation() {
        // Contrato: `SetSelection` exige que `shadow.text` y `shadow.composing`
        // igualen la presentación real; si divergen, `ResyncRequired` sin
        // mutación parcial.
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "XY".to_string(), None);
        let baseline = snapshot_bounded(&state);
        let before_text = state.text().to_string();
        let before_composition = state.composition_range();
        let before_selection = state.anchored_selection();
        let before_preedit_text = state
            .preedit()
            .map(|preedit| preedit.text.clone())
            .expect("preedit presente");

        let mut wrong_text = baseline.text.clone();
        wrong_text.push('!');
        let shadow = TextInputShadow {
            text: wrong_text,
            selection: Utf16Selection::new(1, 0),
            composing: baseline.composing,
        };
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: shadow.selection,
            },
            &shadow,
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
        assert_eq!(state.anchored_selection(), before_selection);
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some(before_preedit_text.as_str())
        );
        let unchanged = snapshot_bounded(&state);
        assert_eq!(unchanged.text, baseline.text);
        assert_eq!(unchanged.composing, baseline.composing);
        assert_eq!(unchanged.selection, baseline.selection);

        let mut divergent_composing = baseline.composing.expect("preedit con región");
        divergent_composing.end = divergent_composing.start;
        let shadow = TextInputShadow {
            text: baseline.text.clone(),
            selection: Utf16Selection::new(1, 0),
            composing: Some(divergent_composing),
        };
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetSelection {
                selection: shadow.selection,
            },
            &shadow,
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
        assert_eq!(state.anchored_selection(), before_selection);
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some(before_preedit_text.as_str())
        );
        let unchanged = snapshot_bounded(&state);
        assert_eq!(unchanged.text, baseline.text);
        assert_eq!(unchanged.composing, baseline.composing);
        assert_eq!(unchanged.selection, baseline.selection);
    }

    #[test]
    fn suggestion_replacement_over_confirmed_text_commits_once() {
        let mut state = TextEditState::with_text("hola");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingRegion {
                range: Utf16Range::new(0, 4),
            },
            &shadow_with_composing("hola", 4, 4, Some(Utf16Range::new(0, 4))),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hola");

        let suggestion = "hola mundo";
        let suggestion_utf16 = utf16_len(suggestion).expect("texto dentro del límite");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: suggestion.to_string(),
            },
            &shadow_with_composing(
                suggestion,
                suggestion_utf16,
                suggestion_utf16,
                Some(Utf16Range::new(0, suggestion_utf16)),
            ),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), "hola", "la sugerencia aún no está confirmada");
        let composing = snapshot_bounded(&state);
        assert_eq!(composing.text, suggestion);
        assert_eq!(
            composing.composing,
            Some(Utf16Range::new(0, suggestion_utf16))
        );

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::CommitText {
                text: suggestion.to_string(),
            },
            &shadow(suggestion, suggestion_utf16, suggestion_utf16),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), suggestion, "el reemplazo se aplica una vez");
        assert_eq!(state.text().matches("hola").count(), 1);
        assert!(state.preedit().is_none());
        let committed = snapshot_bounded(&state);
        assert_eq!(committed.text, suggestion);
        assert_eq!(committed.composing, None);
        assert_eq!(
            committed.selection,
            Utf16Selection::new(suggestion_utf16, suggestion_utf16)
        );
    }

    #[test]
    fn commit_then_recompose_keeps_every_character() {
        let mut state = TextEditState::new();
        let initial = "ab";
        let initial_utf16 = utf16_len(initial).expect("texto dentro del límite");
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: initial.to_string(),
            },
            &shadow_with_composing(
                initial,
                initial_utf16,
                initial_utf16,
                Some(Utf16Range::new(0, initial_utf16)),
            ),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::CommitText {
                text: initial.to_string(),
            },
            &shadow(initial, initial_utf16, initial_utf16),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), initial);
        assert_eq!(state.cursor(), initial.chars().count());

        let emoji = "🙂";
        let recomposed = format!("{initial}{emoji}");
        let recomposed_utf16 = utf16_len(&recomposed).expect("texto dentro del límite");
        let composition_start = initial_utf16;
        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: emoji.to_string(),
            },
            &shadow_with_composing(
                &recomposed,
                recomposed_utf16,
                recomposed_utf16,
                Some(Utf16Range::new(composition_start, recomposed_utf16)),
            ),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: false,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), initial, "la recomposición no pierde 'ab'");

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::CommitText {
                text: emoji.to_string(),
            },
            &shadow(&recomposed, recomposed_utf16, recomposed_utf16),
        );
        assert_eq!(
            outcome,
            ApplyOutcome::Applied {
                text_changed: true,
                composing_changed: true,
                repaint: true,
            }
        );
        assert_eq!(state.text(), recomposed);
        assert!(state.text().starts_with(initial));
        assert_eq!(
            state.text().chars().count(),
            initial.chars().count() + emoji.chars().count()
        );
        assert_eq!(state.cursor(), state.char_len());
        assert!(state.preedit().is_none());
        let snapshot = snapshot_bounded(&state);
        assert_eq!(snapshot.text, recomposed);
        assert_eq!(snapshot.composing, None);
        assert_eq!(
            snapshot.selection,
            Utf16Selection::new(recomposed_utf16, recomposed_utf16)
        );
    }

    #[test]
    fn ack_revision_sequence_applies_each_composing_command_once() {
        let mut mailbox = TextInputMailbox::with_defaults();
        let mut state = TextEditState::new();
        assert_eq!(mailbox.push(composing(1, 1, "c")), TextInputPush::Enqueued);
        assert_eq!(mailbox.push(composing(1, 2, "ca")), TextInputPush::Enqueued);
        assert_eq!(mailbox.push(commit(1, 3, "ca")), TextInputPush::Enqueued);
        assert_eq!(mailbox.push(commit(1, 3, "ca")), TextInputPush::Duplicate);
        assert_eq!(mailbox.len(), 3, "el seq duplicado no se reaplica");

        let last_sent_seq = 3;
        let mut last_ack = 0;
        let mut last_revision = Revision::new(0);
        let mut revision = 0;
        while let Some(event) = mailbox.pop() {
            let (seq, op, shadow) = match event {
                TextInputEvent::Command {
                    seq, op, shadow, ..
                } => (seq, op, shadow),
                TextInputEvent::EndSession { .. } => panic!("se esperaba un comando"),
            };
            let outcome = apply_text_input_op(&mut state, &op, &shadow);
            assert!(
                matches!(outcome, ApplyOutcome::Applied { .. }),
                "seq {seq} debe aplicarse: {outcome:?}"
            );
            assert!(seq > last_ack, "los comandos llegan en orden");
            last_ack = seq;
            revision += 1;
            let snapshot = TextInputSnapshot {
                protocol: PROTOCOL_VERSION,
                session: SessionId::new(1),
                revision: Revision::new(revision),
                ack_seq: seq,
                editor: editor_snapshot(&state),
            };
            assert!(snapshot.validate(), "snapshot válido en seq {seq}");
            assert!(snapshot.validate_ack(last_sent_seq));
            assert!(!snapshot.is_stale_against(last_ack - 1, last_revision));
            last_revision = snapshot.revision;
        }
        assert_eq!(state.text(), "ca");
        assert!(state.preedit().is_none());
        let final_snapshot = snapshot_bounded(&state);
        assert_eq!(final_snapshot.text, "ca");
        assert_eq!(final_snapshot.composing, None);
        assert_eq!(final_snapshot.selection, Utf16Selection::new(2, 2));

        let stale = TextInputSnapshot {
            protocol: PROTOCOL_VERSION,
            session: SessionId::new(1),
            revision: Revision::new(2),
            ack_seq: 2,
            editor: final_snapshot,
        };
        assert!(stale.validate(), "el editor viejo sigue siendo válido");
        assert!(stale.is_stale_against(last_ack, last_revision));
        assert!(!stale.validate_ack(1), "ack por delante de lo emitido");
        assert_eq!(normalize_ack(3, 2), None);
        let mut newer_revision = stale.clone();
        newer_revision.revision = Revision::new(9);
        assert!(
            newer_revision.is_stale_against(last_ack, last_revision),
            "un ack viejo no se rescata con revisión nueva"
        );
        assert_eq!(mailbox.bytes(), 0);
    }

    #[test]
    fn cumulative_composing_payload_is_rejected_without_duplication() {
        // Algunos IMEs envían como composing el campo completo (prefijo
        // confirmado incluido). El motor no debe anexar ese payload al preedit
        // ni duplicarlo: la divergencia con el shadow es ResyncRequired y el
        // estado queda intacto.
        let mut state = TextEditState::with_text("ab");
        state.set_composition((1, 1), "X".to_string(), None);
        let before_text = state.text().to_string();
        let before_composition = state.composition_range();
        let before_preedit = state
            .preedit()
            .map(|preedit| preedit.text.clone())
            .expect("preedit presente");

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: "abX".to_string(),
            },
            &shadow_with_composing("abX", 3, 3, Some(Utf16Range::new(0, 3))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some(before_preedit.as_str())
        );
        assert_eq!(snapshot_bounded(&state).text, "aXb");

        let outcome = apply_text_input_op(
            &mut state,
            &TextInputOp::SetComposingText {
                text: "aXbX".to_string(),
            },
            &shadow_with_composing("aXbX", 4, 4, Some(Utf16Range::new(1, 4))),
        );
        assert_eq!(outcome, ApplyOutcome::ResyncRequired);
        assert_eq!(state.text(), before_text);
        assert_eq!(state.composition_range(), before_composition);
        assert_eq!(snapshot_bounded(&state).text, "aXb");
    }
}
