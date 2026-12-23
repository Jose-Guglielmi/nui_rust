//! Estado de edición de texto v1 (Fase 7): `String` + cursor + selección, y el
//! mapeo tecla→operación. Cursor y selección en índices de CHAR (no bytes) para
//! que ñ/acentos/emoji no rompan el cursor.
//!
//! # Modelo
//!
//! * [`TextEditState`] es puro estado de CPU: no conoce ventanas, GPU ni
//!   portapapeles. El portapapeles lo resuelve el consumidor a partir de
//!   [`EditAction`] ([`EditAction::Copy`], [`EditAction::Cut`],
//!   [`EditAction::Paste`]).
//! * El cursor y el ancla de selección son índices de **char** en
//!   `0..=char_len`, siempre en frontera de carácter. Así `ñ`, acentos o
//!   emoji (multibyte) no parten el string.
//! * `anchor == None` o `anchor == cursor` significa "sin selección";
//!   [`TextEditState::selection`] siempre devuelve el rango ordenado
//!   `(min, max)`.
//! * **Modo single-line (default)**: [`TextEditState::insert_str`] convierte
//!   `\n` y `\r` en espacio, de modo que el texto nunca contiene saltos de
//!   línea y `Enter` no se consume ([`EditAction::None`]). Es el contrato
//!   histórico de [`crate::text_field`].
//! * **Modo multilínea** ([`TextEditState::new_multiline`] /
//!   [`TextEditState::with_text_multiline`]): `insert_str` normaliza
//!   `\r\n` y `\r` a `\n` (un salto por cada fin de línea) y conserva `\n`;
//!   `Enter` inserta exactamente un salto y devuelve
//!   [`EditAction::Changed`]. `Tab`, `Escape`, `ArrowUp`/`ArrowDown` y
//!   `Other` siguen devolviendo [`EditAction::None`]: el movimiento vertical y
//!   el Home/End por línea VISUAL los resuelve el componente que tiene el
//!   layout (ver [`crate::text_area`]), no este estado puro.
//! * Los movimientos y el borrado operan por **clústeres de grafema**, no por
//!   char (ver [Grafemas](#grafemas)).
//!
//! # Límites v1 del modo multilínea
//!
//! * No hay movimiento vertical ni Home/End visual en este tipo: necesita el
//!   layout real de parley y vive en [`crate::text_area`]. Aquí `Home`/`End`
//!   siguen yendo al inicio/fin del TEXTO completo.
//! * Los controles v1 (single-line y multilínea) aún no pintan el preedit,
//!   pero el estado SÍ expone
//!   [`TextEditState::composition_presentation`] (texto confirmado con el
//!   preedit injertado) para el render futuro. El `Commit` (y una tecla que
//!   inserta texto, que confirma antes el preedit) modifica el texto, con la
//!   misma normalización de saltos.
//! * El modelo de índices sigue siendo de char, no de byte, y no promete
//!   afinidad visual perfecta en fronteras bidi/RTL: el componente multilínea
//!   delega la geometría en parley y documenta esa limitación.
//!
//! # Grafemas
//!
//! El modelo de índices **no cambia**: cursor y ancla siguen siendo índices de
//! char en `0..=char_len`. Lo que cambia es *cuánto* salta cada operación:
//!
//! * [`TextEditState::move_left`] / [`TextEditState::move_right`] avanzan o
//!   retroceden un clúster extendido completo (UAX #29 vía
//!   `unicode-segmentation`), también al extender con `shift`.
//! * [`TextEditState::backspace`] borra el clúster anterior al cursor y
//!   [`TextEditState::delete`] el siguiente.
//! * [`TextEditState::move_home`] / [`TextEditState::move_end`] siguen yendo a
//!   los extremos del texto.
//!
//! Ejemplos:
//!
//! * `"e\u{301}"` (`e` + acento combinante, 2 chars): con el cursor al final,
//!   Backspace borra ambos chars de golpe.
//! * `"👍🏻"` (`👍` + `U+1F3FB`, modificador de tono, 2 chars): una sola ←.
//! * `"👨‍👩‍👧‍👦"` (4 emoji unidos por 3 ZWJ, 7 chars): una sola unidad → un
//!   paso de cursor, un borrado y una selección con Shift+←.
//! * ASCII (`"abc"`): cada grafema mide 1 char, así que el comportamiento es
//!   idéntico al de la versión por chars.
//!
//! # Selección programática y palabra
//!
//! * [`TextEditState::set_selection`] fija ancla y caret en índices de char,
//!   los CLAMPEA a `0..=char_len` y los ajusta a **frontera de grafema**
//!   (hacia el inicio del clúster que contiene el índice). Conserva la
//!   dirección: `anchor > caret` deja una selección inversa, que
//!   [`TextEditState::selection`] sigue devolviendo ordenada.
//! * [`TextEditState::select_word_at`] selecciona la palabra UAX #29 que
//!   contiene el índice (vía `unicode-segmentation`) o, si el índice cae en
//!   espacio/puntuación/emoji sin letras, el clúster de grafema que lo
//!   contiene. Deja una selección hacia delante (ancla = inicio, caret = fin).
//!   Un índice `>= char_len` inspecciona el último char; el texto vacío no
//!   crea selección.
//! * [`TextEditState::selected_str`] / [`TextEditState::selected_text`]
//!   exponen la selección prestada o en copia `String` (la que ya usa el
//!   clipboard).
//!
//! # Composición IME (presentación)
//!
//! [`TextEditState::composition_presentation`] devuelve un snapshot
//! [`CompositionPresentation`] mientras hay un preedit activo: el texto
//! confirmado con el **rango reemplazado** sustituido visualmente por el
//! preedit. Ese rango es el explícito de
//! [`TextEditState::set_composition`] si existe; si no, el fallback legado a la
//! selección ordenada o al caret colapsado. [`TextEditState::text`] NO cambia,
//! y el modelo de caret/selección tampoco: el preedit sigue siendo estado de
//! presentación.
//!
//! El snapshot expone el texto de presentación, el rango reemplazado, el
//! rango del preedit, el cursor del IME y los mapeos char confirmado ↔
//! presentación. `Preedit::cursor`, [`TextEditState::set_preedit`] y
//! [`TextEditState::set_composition`] trabajan SIEMPRE con **bytes UTF-8**
//! dentro del preedit: una plataforma que reciba UTF-16 (p. ej. Android) debe
//! convertir el texto a bytes UTF-8 y remapear el cursor antes de llamar.
//! El snapshot convierte esos bytes a chars; el ajuste a frontera UTF-8 es
//! SILENCIOSO: un offset en medio de un char se retrocede a la frontera
//! anterior, sin validar code points ni rechazar el evento.
//!
//! El snapshot muestra el preedit **crudo** (conserva `\r`/`\n`), mientras que
//! `commit_preedit` aplica la normalización de
//! [`TextEditState::insert_str`] (single-line: `\n`/`\r` → espacio;
//! multilínea: CRLF/CR → LF). Es una diferencia intencional y temporal hasta
//! que el render de composición defina su propia normalización; no se cambia
//! el modelo por ello.
//!
//! Durante una composición la selección confirmada no se pinta: la ocupa el
//! preedit.
//!
//! # Rango explícito para InputConnection
//!
//! [`TextEditState::set_composition`] ancla la composición a un rango de chars
//! confirmados ([`TextEditState::composition_range`]) sin tocar el texto, el
//! caret ni la selección. El snapshot y
//! [`TextEditState::commit_preedit`] usan ese rango si existe, aunque caret o
//! selección se muevan después; el commit lo sustituye UNA vez.
//! [`TextEditState::set_preedit`] es la ruta legada: limpia el rango explícito
//! y vuelve a usar la selección/caret vigentes.
//!
//! Cualquier mutación del texto confirmado (`insert_str`, `backspace`,
//! `delete`, `delete_char_range`) invalida y limpia la composición (preedit y
//! rango) para no reutilizar offsets stale; un commit posterior sigue el camino
//! legado. No hay `set_text`/`reset` en este estado: un reemplazo externo del
//! valor se expresa con `insert_str`/`delete_char_range`, que pasan por la
//! misma invalidación. [`TextEditState::delete_char_range`] es la primitiva de
//! borrado por rango de chars para `InputConnection`: preserva y remapea
//! caret/ancla.
//!
//! **UTF-16**: el modelo solo expone índices de char y `Preedit::cursor` en
//! bytes UTF-8. Un `InputConnection` Android seguirá necesitando conversión
//! char ↔ offset UTF-16 (un emoji fuera del BMP ocupa 2 unidades) y deberá
//! entregar bytes UTF-8 a `set_preedit`/`set_composition`; ese mapeo pertenece
//! al adaptador de plataforma, no a este módulo.
//!
//! # Mapeo de teclas
//!
//! [`TextEditState::apply_key`] traduce un [`KeyInfo`] de
//! [`crate::keyboard`] a una operación y devuelve [`EditAction`]. El widget
//! que use este estado decide si marca la tecla como manejada: solo
//! [`EditAction::None`] significa "no consumida" (Enter/Tab/Escape/flechas
//! verticales/otras).
//!
//! * Con `cmd` **o** `ctrl` (cross-platform): `a` selecciona todo, `c` copia
//!   la selección, `x` corta la selección y `v` pide pegar. Cualquier otra
//!   combinación no se consume.
//! * Sin `cmd`/`ctrl`: los caracteres imprimibles se insertan (si hay una
//!   composición activa, primero se confirma el preedit; el texto en
//!   composición ya está en el buffer de un `EditText` Android), Backspace y
//!   Delete borran, las flechas horizontales/Home/End mueven el cursor, y
//!   `shift` extiende la selección.

use crate::keyboard::{EngineKey, KeyInfo};
use crate::text_input::InputFilter;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Resultado de aplicar una tecla al estado de edición.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditAction {
    /// Tecla no consumida (Enter/Tab/Escape/otras): el campo NO debe marcarla
    /// manejada.
    None,
    /// El estado cambió (insert/borrado/movimiento/selección): repintar.
    Changed,
    /// Copiar este texto al portapapeles (el estado NO cambió).
    Copy(String),
    /// Cortar: el estado YA borró la selección; copiar este texto al
    /// portapapeles.
    Cut(String),
    /// Pegar: leer el portapapeles (fuera de este módulo) y llamar a
    /// [`TextEditState::insert_str`].
    Paste,
}

/// Composición IME en curso (texto preedit), separada del texto real.
///
/// # Contrato
///
/// * **El preedit NO entra en [`TextEditState::text`]**. Mientras haya una
///   composición activa, [`TextEditState::preedit`] devuelve este valor y
///   `text()` sigue siendo el texto confirmado. Así un preedit no dispara la
///   validación de la app ni se mezcla con el modelo de selección/cursor.
/// * `cursor` es el rango `(inicio, fin)` en **bytes UTF-8** dentro de
///   `text` (convención de winit 0.30). Es SIEMPRE UTF-8: si la plataforma
///   reporta offsets UTF-16 debe convertir el preedit a bytes UTF-8 y remapear
///   el cursor antes de [`TextEditState::set_preedit`]. El engine lo guarda
///   tal cual; [`TextEditState::composition_presentation`] lo convierte a
///   chars de presentación. Un byte en medio de un char UTF-8 se ajusta en
///   silencio a la frontera anterior: no se valida que el rango caiga en
///   límites de code point ni se rechaza el evento.
/// * Los controles v1 aún no pintan el preedit (no hay primitiva de subrayado
///   en `Paint`); el snapshot [`CompositionPresentation`] está disponible para
///   el render futuro.
/// * El texto se confirma al llegar `Ime::Commit`: el widget llama a
///   [`TextEditState::commit_preedit`], que sustituye el rango de composición
///   (explícito si existe; si no, la selección/caret) y limpia la composición.
/// * [`TextEditState::composition_presentation`] convierte este preedit en un
///   snapshot de presentación sin tocar `text`; ahí se normalizan los bytes
///   de `cursor` a frontera de char.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Preedit {
    /// Texto en composición (NO confirmado; no forma parte del valor).
    pub text: String,
    /// Rango `(inicio, fin)` en **bytes UTF-8** del cursor dentro de `text`.
    ///
    /// La plataforma debe convertir UTF-16 (u otra unidad) a bytes UTF-8 antes
    /// de construir este valor; el snapshot convierte esos bytes a chars.
    pub cursor: Option<(usize, usize)>,
}

/// Snapshot de presentación de la composición IME sobre el texto confirmado.
///
/// Se obtiene de [`TextEditState::composition_presentation`] mientras hay un
/// [`Preedit`] activo. **No muta** el estado ni forma parte de
/// [`TextEditState::text`].
///
/// # Contrato
///
/// * [`CompositionPresentation::text`] es el texto confirmado con el rango
///   reemplazado sustituido por el texto del preedit.
/// * El rango reemplazado ([`CompositionPresentation::replaced_range`]) es el
///   **explícito** de [`TextEditState::set_composition`] si existe; si no, la
///   selección ordenada o el caret colapsado (compatibilidad legada). Mover
///   caret/selección no cambia un rango explícito; las ediciones del texto
///   confirmado invalidan la composición.
/// * [`CompositionPresentation::preedit_range`] es el rango del preedit dentro
///   del texto de presentación. Durante la composición la selección
///   confirmada no se pinta: ese rango la ocupa.
/// * Todos los índices son de **char**. Los mapeos
///   [`CompositionPresentation::presentation_index`] y
///   [`CompositionPresentation::confirmed_index`] clampan sus argumentos y
///   resultados a `0..=len`; dentro del rango reemplazado/preedit el mapeo es
///   ambiguo y se resuelve hacia el extremo más cercano (documentado en cada
///   método).
/// * [`CompositionPresentation::cursor`] es el cursor/selección que reporta el
///   IME, normalizado: bytes fuera de rango o en medio de un char UTF-8 se
///   ajustan a la frontera anterior, el par se ordena y se convierte a chars
///   de presentación. Preedit vacío o cursor ausente → `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionPresentation {
    text: String,
    replaced: (usize, usize),
    preedit: (usize, usize),
    confirmed_len: usize,
    presentation_len: usize,
    cursor: Option<(usize, usize)>,
}

impl CompositionPresentation {
    /// Texto de presentación: confirmado con el preedit injertado.
    ///
    /// Es una copia `String`: construir el snapshot puede requerir concatenar
    /// prefijo + preedit + sufijo. [`TextEditState::text`] conserva el texto
    /// confirmado sin cambios.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Rango `(inicio, fin)` de **chars del texto confirmado** que el preedit
    /// reemplaza visualmente (`inicio <= fin`).
    ///
    /// Es el rango explícito de [`TextEditState::set_composition`] si existe;
    /// sin él, la selección ordenada o el caret colapsado. Es el rango que
    /// `commit_preedit` sustituye.
    #[must_use]
    pub fn replaced_range(&self) -> (usize, usize) {
        self.replaced
    }

    /// Rango `(inicio, fin)` de **chars del texto de presentación** ocupado
    /// por el preedit. Con preedit vacío es un rango colapsado en
    /// `replaced_range().0`.
    #[must_use]
    pub fn preedit_range(&self) -> (usize, usize) {
        self.preedit
    }

    /// Cursor/selección del IME como rango ordenado de **chars de
    /// presentación**, o `None` si no hay cursor o el preedit está vacío.
    ///
    /// Para obtener el rango relativo dentro del preedit, resta
    /// `preedit_range().0` a ambos extremos.
    #[must_use]
    pub fn cursor(&self) -> Option<(usize, usize)> {
        self.cursor
    }

    /// Mapea un índice de char del texto **confirmado** a un índice de char de
    /// la **presentación**.
    ///
    /// * `confirmed_char` se clampa a `0..=confirmed_len`.
    /// * Antes del rango reemplazado: identidad.
    /// * Después del rango reemplazado: se descuenta el texto oculto y se suma
    ///   el tamaño del preedit.
    /// * Dentro del rango reemplazado (ambigüedad: ese texto no se ve): se
    ///   proyecta dentro del preedit, clampeado a su longitud.
    #[must_use]
    pub fn presentation_index(&self, confirmed_char: usize) -> usize {
        let index = confirmed_char.min(self.confirmed_len);
        let (start, end) = self.replaced;
        let preedit_len = self.preedit.1 - self.preedit.0;
        if index <= start {
            index
        } else if index >= end {
            index - (end - start) + preedit_len
        } else {
            start + (index - start).min(preedit_len)
        }
    }

    /// Mapea un índice de char de la **presentación** a un índice de char del
    /// texto **confirmado**.
    ///
    /// * `presentation_char` se clampa a `0..=presentation_len`.
    /// * Antes del preedit: identidad.
    /// * Después del preedit: se descuenta su longitud y se suma el texto
    ///   confirmado reemplazado.
    /// * Dentro del preedit (texto no confirmado): se proyecta dentro del
    ///   rango reemplazado, clampeado a su longitud. Con preedit vacío, el
    ///   límite colapsado cae al **inicio** del rango reemplazado.
    #[must_use]
    pub fn confirmed_index(&self, presentation_char: usize) -> usize {
        let index = presentation_char.min(self.presentation_len);
        let (start, end) = self.replaced;
        let preedit_end = self.preedit.1;
        if index <= start {
            index
        } else if index >= preedit_end {
            end + (index - preedit_end)
        } else {
            start + (index - start).min(end - start)
        }
    }
}

/// Cambio elemental de texto registrado por la primitiva de reemplazo.
#[derive(Debug, Clone)]
struct EditDelta {
    /// Inicio en chars del rango reemplazado (en el texto previo a este delta).
    start: usize,
    /// Texto que había en el rango (comparación O(tamaño de edición)).
    removed: String,
    /// Texto que quedó en el rango.
    inserted: String,
}

/// Marca que delimita el inicio de una operación de edición.
///
/// La usan los editores para decidir si una operación pública cambió el valor
/// neto sin copiar el texto completo. Los campos son privados: el consumidor
/// solo pasa la marca a [`TextEditState::finish_edit`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct EditMark {
    revision: u64,
    delta_start: usize,
    original_len: usize,
}

/// Chunk de diferencia neta respecto al texto del `EditMark`: `original` es el
/// contenido que había en el rango y `current` el que hay ahora.
#[derive(Debug, Clone)]
struct NetChunk {
    orig_start: usize,
    original: String,
    current: String,
}

/// Estado de edición de texto: texto, cursor y ancla de selección, todos en
/// índices de char. Puede ser single-line (default) o multilínea.
pub struct TextEditState {
    text: String,
    /// Número de chars del texto, cacheado. Se invalida en la primitiva ÚNICA
    /// de reemplazo (`replace_confirmed_range`).
    char_len: usize,
    /// Índice de CHAR del cursor en `0..=char_len`.
    cursor: usize,
    /// `Some(ancla)` con `ancla != cursor` → selección activa.
    anchor: Option<usize>,
    /// Composición IME en curso, SIEMPRE fuera de `text` (ver [`Preedit`]).
    preedit: Option<Preedit>,
    /// Rango explícito de chars CONFIRMADOS que reemplaza una composición
    /// anclada (`set_composition`). `None` = composición legada (`set_preedit`)
    /// que usa la selección/caret vigentes.
    composition_range: Option<(usize, usize)>,
    /// Filtro de entrada aplicado a cada inserción del texto confirmado.
    /// Default [`InputFilter::None`].
    input_filter: InputFilter,
    /// `false` = single-line (§ contrato histórico); `true` = multilínea
    /// (normaliza CRLF/CR a LF y deja que `Enter` inserte un salto).
    multiline: bool,
    /// Contador monótono de cambios REALES del texto confirmado. Ver
    /// [`TextEditState::revision`].
    revision: u64,
    /// Deltas de la operación de edición en curso. Solo se graban mientras
    /// `recording` está activo (entre `begin_edit` y `finish_edit`).
    deltas: Vec<EditDelta>,
    /// `true` mientras una operación delimitada por `begin_edit`/`finish_edit`
    /// graba deltas. Sin grabación activa la primitiva de reemplazo solo
    /// avanza la revisión, así un consumidor directo no acumula memoria.
    recording: bool,
}

/// Snapshot inmutable del editor recibido por callbacks de teclado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEditSnapshot {
    /// Texto confirmado (sin preedit del IME).
    pub text: String,
    /// Caret en índices de char.
    pub caret: usize,
    /// Ancla y caret `(anchor, caret)` en índices de char; conserva dirección.
    pub selection: Option<(usize, usize)>,
}

impl TextEditSnapshot {
    /// Copia el estado visible al momento de despachar un evento.
    #[must_use]
    pub fn from_state(state: &TextEditState) -> Self {
        let (anchor, caret) = state.anchored_selection();
        Self {
            text: state.text().to_owned(),
            caret,
            selection: (anchor != caret).then_some((anchor, caret)),
        }
    }
}

impl TextEditState {
    /// Estado vacío single-line: texto `""`, cursor en 0 y sin selección.
    #[must_use]
    pub fn new() -> Self {
        Self::with_mode(String::new(), false)
    }

    /// Estado vacío multilínea: texto `""`, cursor en 0 y sin selección.
    ///
    /// Mismo modelo de índices que [`TextEditState::new`], pero
    /// [`TextEditState::insert_str`] normaliza `\r\n`/`\r` a `\n` y `Enter`
    /// inserta un salto ([`EditAction::Changed`]).
    #[must_use]
    pub fn new_multiline() -> Self {
        Self::with_mode(String::new(), true)
    }

    /// Estado single-line con `text` y el cursor posicionado al final, sin
    /// selección.
    ///
    /// Conserva el contrato histórico: el texto se guarda TAL CUAL (este
    /// constructor no sanea saltos; la normalización ocurre al insertar). Para
    /// contenido multilínea normalizado usa
    /// [`TextEditState::with_text_multiline`].
    #[must_use]
    pub fn with_text(text: &str) -> Self {
        Self::with_mode(text.to_string(), false)
    }

    /// Estado multilínea con `text` normalizado (`\r\n` y `\r` → `\n`) y el
    /// cursor al final, sin selección.
    #[must_use]
    pub fn with_text_multiline(text: &str) -> Self {
        Self::with_mode(normalize_newlines(text), true)
    }

    /// Constructor interno: texto ya preparado + modo.
    fn with_mode(text: String, multiline: bool) -> Self {
        let char_len = text.chars().count();
        let cursor = char_len;
        Self {
            text,
            char_len,
            cursor,
            anchor: None,
            preedit: None,
            composition_range: None,
            input_filter: InputFilter::None,
            multiline,
            revision: 0,
            deltas: Vec::new(),
            recording: false,
        }
    }

    /// ¿Está en modo multilínea? (`false` = single-line, el default).
    #[must_use]
    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    /// Filtro de entrada vigente.
    #[must_use]
    pub fn input_filter(&self) -> InputFilter {
        self.input_filter
    }

    /// Cambia el filtro de entrada. No muta el texto ya existente: el filtro
    /// se aplica a las inserciones posteriores (teclas, IME, pegado y
    /// reemplazo de selección).
    pub fn set_input_filter(&mut self, filter: InputFilter) {
        self.input_filter = filter;
    }

    /// Texto actual.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Posición del cursor como índice de char (`0..=char_len`).
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Número de chars del texto (longitud del cursor en índices de char).
    #[must_use]
    pub fn char_len(&self) -> usize {
        self.char_len
    }

    /// Revisión del texto confirmado: avanza SOLO en la primitiva de reemplazo
    /// de rango y únicamente cuando el contenido del rango cambia.
    ///
    /// # Desbordamiento
    ///
    /// Se incrementa con `wrapping_add`. Solo se compara por igualdad y dentro
    /// de una misma operación, así que el desbordamiento es imposible en la
    /// práctica (harían falta `2^64` ediciones dentro de una operación). No
    /// debe usarse como valor monótono global.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Marca el inicio de una operación de edición, activa la grabación de
    /// deltas y reinicia el buffer reutilizable.
    ///
    /// Los movimientos de caret/selección o los cambios de preedit no deben
    /// llamarla (no mutan el texto). El buffer se vacía; la marca conserva la
    /// revisión y la longitud original para verificar el resultado neto.
    /// Toda operación abierta debe cerrarse con [`TextEditState::finish_edit`].
    pub(crate) fn begin_edit(&mut self) -> EditMark {
        self.deltas.clear();
        self.recording = true;
        EditMark {
            revision: self.revision,
            delta_start: 0,
            original_len: self.char_len(),
        }
    }

    /// Cierra la operación abierta con `begin_edit`: calcula el resultado neto
    /// respecto a `mark`, desactiva la grabación y vacía el buffer de deltas
    /// (conservando su capacidad).
    ///
    /// Es el cierre obligatorio de `begin_edit`: fuera de una operación
    /// delimitada la primitiva de reemplazo no acumula deltas, así que un
    /// consumidor directo de [`TextEditState`] no puede crecer en memoria sin
    /// límite. Solo la PRIMERA llamada con una marca ve los deltas; tras ella
    /// el buffer queda vacío.
    pub(crate) fn finish_edit(&mut self, mark: &EditMark) -> bool {
        let changed = self.net_changed(mark);
        self.recording = false;
        self.deltas.clear();
        changed
    }

    /// ¿Cambió el resultado NETO del texto desde `mark`?
    ///
    /// Devolución temprana `false` si la revisión no cambió. Si cambió,
    /// reconstruye las diferencias netas desde los deltas (O(deltas) y O(tamaño
    /// de edición), sin copiar el texto completo): un reemplazo `"a"`→`"a"` o
    /// un cortar+pegar idéntico en la misma operación devuelven `false`.
    ///
    /// Uso interno de [`TextEditState::finish_edit`]: el consumidor cierra la
    /// operación con esa función, no consulta el buffer directamente.
    #[must_use]
    pub(crate) fn net_changed(&self, mark: &EditMark) -> bool {
        if self.revision == mark.revision {
            return false;
        }
        let deltas = &self.deltas[mark.delta_start.min(self.deltas.len())..];
        if deltas.is_empty() {
            return false;
        }
        let mut chunks: Vec<NetChunk> = Vec::new();
        for delta in deltas {
            apply_net_delta(&mut chunks, delta, mark.original_len);
        }
        chunks.iter().any(|chunk| chunk.original != chunk.current)
    }

    /// Selección activa como `(inicio, fin)` en chars y ordenada
    /// (`inicio <= fin`), o `None` si no hay ancla o el ancla coincide con el
    /// cursor.
    #[must_use]
    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some(if anchor < self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        })
    }

    /// Ancla y caret sin ordenar, para snapshots `InputConnection`.
    ///
    /// Sin ancla (`anchor == None`) devuelve `(cursor, cursor)`. Conserva la
    /// dirección: `anchor > caret` es una selección inversa. Es `pub(crate)`:
    /// el tipo público sigue exponiendo solo [`Self::selection`] ordenada.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn anchored_selection(&self) -> (usize, usize) {
        (self.anchor.unwrap_or(self.cursor), self.cursor)
    }

    /// Duplica el estado para aplicar una operación de forma transaccional.
    ///
    /// `pub(crate)` a propósito: el consumidor externo no recibe `Clone`
    /// público; `text_input` prepara un working copy y solo lo publica si la
    /// transformación contra el shadow es válida.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn duplicate(&self) -> Self {
        Self {
            text: self.text.clone(),
            char_len: self.char_len,
            cursor: self.cursor,
            anchor: self.anchor,
            preedit: self.preedit.clone(),
            composition_range: self.composition_range,
            input_filter: self.input_filter,
            multiline: self.multiline,
            revision: self.revision,
            deltas: Vec::new(),
            recording: false,
        }
    }

    /// Inserta `s` en el cursor, reemplazando la selección si la hay. El
    /// cursor queda justo tras lo insertado y la selección se deselecciona.
    ///
    /// * Single-line (default): los `\n` y `\r` de `s` se reemplazan por
    ///   espacio (contrato histórico).
    /// * Multilínea: `\r\n` y `\r` se normalizan a `\n`; los `\n` se
    ///   conservan. Nunca se inserta `\r` en el texto.
    /// * Una mutación REAL del texto confirmado invalida el preedit y el rango
    ///   de composición; un no-op (sin selección y `s` vacío) los conserva.
    pub fn insert_str(&mut self, s: &str) {
        let sanitized = self.sanitize_for_mode(s);
        let (start, end) = match self.selection() {
            Some(range) => range,
            None => (self.cursor, self.cursor),
        };
        let sanitized = self
            .input_filter
            .filter_insertion(&self.text, (start, end), &sanitized);
        let inserted_chars = sanitized.chars().count();
        // Editar el texto confirmado invalida cualquier composición anclada:
        // sus offsets dejarían de ser fiables. Un no-op (sin selección y `s`
        // vacío) no la toca.
        if start != end || !sanitized.is_empty() {
            self.invalidate_composition();
        }
        self.replace_confirmed_range(start, end, &sanitized);
        self.cursor = start + inserted_chars;
        self.anchor = None;
    }

    /// Borra la selección si la hay; si no, borra el clúster de grafema
    /// anterior al cursor (por ejemplo un emoji ZWJ completo o una `e` con
    /// acento combinante).
    ///
    /// Si borra de verdad (selección o clúster previo), invalida el preedit y
    /// el rango de composición. En los límites sin cambio, los conserva.
    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let step = grapheme_len_backward(&self.text, self.cursor);
        if step == 0 {
            return;
        }
        let start = self.cursor - step;
        self.invalidate_composition();
        self.replace_confirmed_range(start, self.cursor, "");
        self.cursor = start;
        self.anchor = None;
    }

    /// Borra la selección si la hay; si no, borra el clúster de grafema
    /// siguiente al cursor (el clúster entero, no un solo char).
    ///
    /// Si borra de verdad (selección o clúster siguiente), invalida el preedit
    /// y el rango de composición. En los límites sin cambio, los conserva.
    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        let step = grapheme_len_forward(&self.text, self.cursor);
        if step == 0 {
            return;
        }
        let end = self.cursor + step;
        self.invalidate_composition();
        self.replace_confirmed_range(self.cursor, end, "");
        self.anchor = None;
    }

    /// Borra el rango de **chars** `[start, end)` sin pasar por el
    /// portapapeles ni callbacks de la app.
    ///
    /// # Contrato
    ///
    /// * `start`/`end` son índices de char (no bytes ni UTF-16): un adaptador
    ///   `InputConnection` debe convertir sus offsets UTF-16 a char antes de
    ///   llamar. Se ordenan (rango inverso permitido) y se CLAMPEAN a
    ///   `0..=char_len`.
    /// * El rango efectivo se expande a fronteras de grafema: inicio hacia
    ///   atrás y fin hacia adelante. Si cae dentro de un emoji compuesto,
    ///   acento combinante, etc., se borra el clúster completo; nunca se parte
    ///   un grafema.
    /// * Rango vacío tras ordenar/clamp (incluido pasado el final) → `false`
    ///   y **ningún** cambio de texto, cursor, selección ni composición.
    /// * En éxito borra una sola vez y remapea cursor y ancla: posiciones
    ///   `<= inicio` quedan igual; `>= fin` se desplazan a la izquierda; las
    ///   interiores caen al inicio. Se conserva la dirección de la selección y,
    ///   si ancla y cursor colapsan, la selección queda en `None`.
    /// * El remapeo garantiza frontera de **char**, no de **grafema**: tras
    ///   una fusión RI/ZWJ el borde visible puede caer dentro de un clúster.
    ///   Conservar el offset de char mantiene la correspondencia con UTF-16 sin
    ///   fingir una corrección universal de grafema. Para interacción visual,
    ///   el editor de plataforma debe re-snap la selección con
    ///   [`TextEditState::set_selection`], que ajusta a grafemas.
    /// * El borrado invalida la composición IME activa (preedit y rango
    ///   explícito) para no reutilizar offsets stale. Un fallo (`false`) no la
    ///   toca.
    /// * No normaliza saltos de línea: borra el rango crudo.
    ///
    /// Es la primitiva de UN rango para `InputConnection`
    /// (`deleteSurroundingText` BEFORE/AFTER). Un comando de dos rangos debe
    /// calcular ambos contra el MISMO snapshot del texto y aplicarlos como una
    /// transacción en el editor futuro; esta función no aplica cambios
    /// parciales si un rango es inválido (devuelve `false`).
    #[must_use]
    pub fn delete_char_range(&mut self, start: usize, end: usize) -> bool {
        let char_len = self.char_len();
        let (first, last) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let first = first.min(char_len);
        let last = last.min(char_len);
        if first == last {
            return false;
        }
        let start = snap_grapheme_boundary(&self.text, first);
        let end = snap_grapheme_boundary_forward(&self.text, last);
        if start >= end {
            return false;
        }
        self.invalidate_composition();
        self.replace_confirmed_range(start, end, "");
        self.cursor = remap_after_delete(self.cursor, start, end);
        self.anchor = self
            .anchor
            .map(|anchor| remap_after_delete(anchor, start, end));
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
        true
    }

    /// Rango de chars `[start, end)` expandido a fronteras de grafema.
    ///
    /// Devuelve `None` si el rango es vacío tras clamp. `pub(crate)` para que
    /// `text_input` pueda fusionar los dos rangos de `deleteSurroundingText`
    /// antes de borrar y no tratar como fallo un rango ya absorbido.
    #[must_use]
    pub(crate) fn grapheme_range(&self, start: usize, end: usize) -> Option<(usize, usize)> {
        grapheme_range_in_text(&self.text, start, end)
    }

    /// Borra `[start, end)` preservando una composición explícita si el
    /// borrado no la intersecta.
    ///
    /// Remapea `composition_range` y caret/ancla como
    /// [`TextEditState::delete_char_range`], pero NO limpia preedit ni rango
    /// explícito. Si el rango efectivo intersecta la composición, o si la
    /// composición es legacy (sin `composition_range`), devuelve `false` y no
    /// muta nada. `pub(crate)` para el camino de `DeleteSurrounding` con span
    /// preservado.
    pub(crate) fn delete_char_range_preserving_composition(
        &mut self,
        start: usize,
        end: usize,
    ) -> bool {
        let char_len = self.char_len();
        let (first, last) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let first = first.min(char_len);
        let last = last.min(char_len);
        if first == last {
            return false;
        }
        let start = snap_grapheme_boundary(&self.text, first);
        let end = snap_grapheme_boundary_forward(&self.text, last);
        if start >= end {
            return false;
        }
        let Some((composition_start, composition_end)) = self.composition_range else {
            return false;
        };
        if composition_start < composition_end && start < composition_end && end > composition_start
        {
            return false;
        }
        self.replace_confirmed_range(start, end, "");
        self.cursor = remap_after_delete(self.cursor, start, end);
        self.anchor = self
            .anchor
            .map(|anchor| remap_after_delete(anchor, start, end));
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
        let new_start = remap_after_delete(composition_start, start, end);
        let new_end = remap_after_delete(composition_end, start, end);
        self.composition_range = Some((new_start, new_end));
        true
    }

    /// Mueve el cursor un clúster de grafema a la izquierda. Sin `extend`,
    /// colapsa la selección al inicio del rango; con `extend`, extiende la
    /// selección.
    pub fn move_left(&mut self, extend: bool) {
        if !extend {
            if let Some((start, _)) = self.selection() {
                self.cursor = start;
                self.anchor = None;
                return;
            }
            self.anchor = None;
            let step = grapheme_len_backward(&self.text, self.cursor);
            self.cursor -= step;
            return;
        }
        self.anchor.get_or_insert(self.cursor);
        let step = grapheme_len_backward(&self.text, self.cursor);
        self.cursor -= step;
    }

    /// Mueve el cursor un clúster de grafema a la derecha. Sin `extend`,
    /// colapsa la selección al final del rango; con `extend`, extiende la
    /// selección.
    pub fn move_right(&mut self, extend: bool) {
        if !extend {
            if let Some((_, end)) = self.selection() {
                self.cursor = end;
                self.anchor = None;
                return;
            }
            self.anchor = None;
            let step = grapheme_len_forward(&self.text, self.cursor);
            self.cursor += step;
            return;
        }
        self.anchor.get_or_insert(self.cursor);
        let step = grapheme_len_forward(&self.text, self.cursor);
        self.cursor += step;
    }

    /// Mueve el cursor al inicio (0). Con `extend`, extiende la selección
    /// hasta 0.
    pub fn move_home(&mut self, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = 0;
    }

    /// Mueve el cursor al final (`char_len`). Con `extend`, extiende la
    /// selección hasta el final.
    pub fn move_end(&mut self, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = self.char_len();
    }

    /// Coloca el cursor en `char_index` (índice de CHAR) COLAPSANDO la
    /// selección (ancla a `None`).
    ///
    /// Es la operación del click con posición: el hit-test de x del shaping
    /// ([`crate::text::TextLayout::index_at_x`] o
    /// [`crate::text::TextLayout::index_at_point`]) devuelve un índice de char
    /// y este método lo aplica al modelo.
    ///
    /// * `char_index` se CLAMPEA a `0..=char_len` (nunca deja el cursor fuera
    ///   del invariante del módulo; un índice desbordado por redondeo del
    ///   shaping termina al final del texto).
    /// * A diferencia de [`TextEditState::move_end`], aquí el índice es
    ///   EXACTO: no salta por grafemas (el shaping ya entrega fronteras de
    ///   clúster).
    pub fn set_cursor_at_char(&mut self, char_index: usize) {
        self.set_cursor_at_char_extend(char_index, false);
    }

    /// Coloca el cursor en `char_index` conservando o colapsando la selección.
    ///
    /// * `extend == false`: idéntico a [`TextEditState::set_cursor_at_char`]
    ///   (ancla a `None`).
    /// * `extend == true`: si no había ancla, la fija en el cursor ACTUAL
    ///   antes de moverlo (semántica Shift+movimiento); si ya había una, la
    ///   conserva. Así `Shift+Home/End/↑/↓` del componente multilínea
    ///   construyen selecciones con el mismo modelo de ancla que
    ///   [`TextEditState::move_left`] y compañía.
    ///
    /// `char_index` se CLAMPEA a `0..=char_len`.
    pub fn set_cursor_at_char_extend(&mut self, char_index: usize, extend: bool) {
        let cursor = char_index.min(self.char_len());
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = cursor;
    }

    /// Fija ancla y caret de golpe, ambas en índices de **char**.
    ///
    /// # Contrato
    ///
    /// * `anchor` y `caret` se CLAMPEAN a `0..=char_len`.
    /// * Cada índice se ajusta a **frontera de grafema**: si cae dentro de un
    ///   clúster (por ejemplo en medio de `"👍🏻"`, de una `e` + acento
    ///   combinante o de una familia ZWJ), retrocede al inicio del clúster.
    ///   Así la selección nunca parte un grafema, igual que las operaciones de
    ///   cursor y borrado.
    /// * Se conserva la **dirección**: `anchor < caret` es una selección
    ///   hacia delante y `anchor > caret` una inversa; [`Self::selection`]
    ///   sigue devolviendo el rango ordenado.
    /// * `anchor == caret` (tras clamp/ajuste) equivale a colapsar la
    ///   selección: el ancla queda en `None`.
    /// * No toca el preedit ni el texto. Es la operación para click+arrastre,
    ///   selección por palabra y doble click.
    pub fn set_selection(&mut self, anchor: usize, caret: usize) {
        let char_len = self.char_len();
        let anchor = snap_grapheme_boundary(&self.text, anchor.min(char_len));
        let caret = snap_grapheme_boundary(&self.text, caret.min(char_len));
        self.cursor = caret;
        self.anchor = if anchor == caret { None } else { Some(anchor) };
    }

    /// Selecciona la palabra que contiene `char_index` según los límites de
    /// palabra UAX #29 de `unicode-segmentation`.
    ///
    /// # Contrato
    ///
    /// * `char_index` se CLAMPEA a `0..=char_len`. Un índice `>= char_len`
    ///   inspecciona el ÚLTIMO char (doble click al final del texto).
    /// * Si el segmento de palabra que contiene el char tiene algún carácter
    ///   alfanumérico, se selecciona el segmento completo. Los segmentos
    ///   UAX #29 ya agrupan letras/dígitos con acentos combinantes, apóstrofos
    ///   internos y uniones de palabra.
    /// * **Fallback** para espacios, puntuación, saltos de línea y emoji (sin
    ///   carácter alfanumérico): se selecciona el clúster de **grafema** que
    ///   contiene el índice, no una palabra vecina. Así el doble click sobre
    ///   una coma selecciona la coma, y sobre un emoji compuesto (ZWJ o
    ///   modificador de tono) selecciona el emoji entero.
    /// * Los límites del segmento se normalizan siempre al **grafema**: el
    ///   inicio retrocede y el fin avanza hasta la frontera del clúster. Así,
    ///   aunque la segmentación de palabra corte dentro de un grafema (p. ej.
    ///   entre un Prepend `U+0600` y su letra), la selección se expande al
    ///   clúster completo.
    /// * La selección resultante es siempre hacia delante (ancla = inicio,
    ///   caret = fin). Texto vacío: cursor en 0 y sin selección.
    /// * No modifica el texto ni el preedit.
    pub fn select_word_at(&mut self, char_index: usize) {
        let char_len = self.char_len();
        if char_len == 0 {
            self.cursor = 0;
            self.anchor = None;
            return;
        }
        // `char_len` inspecciona el último char; el resto, el char exacto.
        let probe = char_index.min(char_len - 1);
        match word_or_grapheme_range_at(&self.text, probe) {
            Some((start, end)) => {
                self.anchor = Some(start);
                self.cursor = end;
            }
            // Inalcanzable: `probe < char_len` y los grafemas particionan el
            // texto. Se deja una salida sin selección para no panickear si una
            // futura versión de la segmentación cambiara ese invariante.
            None => {
                self.cursor = probe;
                self.anchor = None;
            }
        }
    }

    /// Selecciona todo el texto (ancla en 0, cursor al final) si hay algo que
    /// seleccionar; con texto vacío no hay selección.
    pub fn select_all(&mut self) {
        let char_len = self.char_len();
        if char_len == 0 {
            self.cursor = 0;
            self.anchor = None;
            return;
        }
        self.anchor = Some(0);
        self.cursor = char_len;
    }

    /// Quita la selección (ancla a `None`) conservando la posición del
    /// cursor.
    pub fn deselect(&mut self) {
        self.anchor = None;
    }

    /// Composición IME en curso, si la hay.
    ///
    /// El preedit NO forma parte de [`TextEditState::text`]: es estado
    /// transitorio de presentación (ver [`Preedit`]).
    #[must_use]
    pub fn preedit(&self) -> Option<&Preedit> {
        self.preedit.as_ref()
    }

    /// Ancla la composición IME a un rango **explícito** de chars confirmados.
    ///
    /// Es la primitiva para `InputConnection::setComposingRegion` /
    /// `setComposingText`: la composición puede cubrir texto YA confirmado y
    /// no depende de la selección mutable del modelo.
    ///
    /// # Contrato
    ///
    /// * `replaced` son índices de char del texto confirmado. Se ordenan
    ///   (rango inverso permitido), se CLAMPEAN a `0..=char_len` y se ajustan
    ///   a grafemas: inicio hacia atrás (`floor`) y fin hacia adelante
    ///   (`ceil`). Un rango colapsado dentro de un clúster se expande al
    ///   clúster completo.
    /// * `text` es el preedit CRUDO: NO modifica `text()` confirmado.
    /// * `cursor` son **bytes UTF-8** dentro de `text`, igual que en
    ///   [`Preedit::cursor`]. Se guarda crudo; el snapshot lo convierte a
    ///   chars.
    /// * NO toca el texto confirmado, el caret ni la selección; solo reemplaza
    ///   la composición previa (explícita o legada).
    /// * Mover caret/selección después de fijar el rango NO lo altera:
    ///   [`TextEditState::composition_presentation`] y
    ///   [`TextEditState::commit_preedit`] siguen usando este rango.
    /// * Cualquier mutación del texto confirmado (`insert_str`, `backspace`,
    ///   `delete`, `delete_char_range`) invalida y limpia la composición para
    ///   no reutilizar offsets stale.
    pub fn set_composition(
        &mut self,
        replaced: (usize, usize),
        text: String,
        cursor: Option<(usize, usize)>,
    ) {
        let range = self.normalize_composition_range(replaced);
        self.composition_range = Some(range);
        self.preedit = Some(Preedit { text, cursor });
    }

    /// Rango explícito de chars confirmados que reemplaza la composición
    /// anclada, o `None` si no hay rango explícito.
    ///
    /// Devuelve `None` sin composición y para una composición legada creada
    /// con [`TextEditState::set_preedit`]. El rango se devuelve tal como quedó
    /// normalizado en [`TextEditState::set_composition`].
    #[must_use]
    pub fn composition_range(&self) -> Option<(usize, usize)> {
        self.composition_range
    }

    /// Actualiza SOLO el cursor/selección del preedit, conservando texto y
    /// rango de composición.
    ///
    /// `cursor` son bytes UTF-8 dentro de `preedit.text` (misma convención que
    /// [`Preedit::cursor`]). La primitiva guarda el par CRUDO; el snapshot
    /// ordena/clampa al presentarlo. Devuelve `false` si no hay preedit.
    ///
    /// `pub(crate)` para `text_input`: permite representar una selección
    /// estrictamente interior al preedit sin inventar un caret confirmado.
    pub(crate) fn set_preedit_cursor(&mut self, cursor: Option<(usize, usize)>) -> bool {
        let Some(preedit) = self.preedit.as_mut() else {
            return false;
        };
        preedit.cursor = cursor;
        true
    }

    /// Registra/actualiza la composición IME en curso SIN tocar el texto real.
    ///
    /// `cursor` es un rango de **bytes UTF-8** dentro de `text` (winit 0.30).
    /// Si la plataforma usa UTF-16 (Android), convierte el texto y remapea el
    /// cursor a bytes UTF-8 antes de llamar aquí. Se guarda crudo; el snapshot
    /// lo convierte a chars y ajusta offsets no-frontera en silencio.
    /// Llamar repetidamente durante la composición solo reemplaza el preedit;
    /// ni `text`, ni `cursor` (caret), ni la selección cambian.
    ///
    /// Es la ruta LEGADA: limpia cualquier rango explícito previo, así el
    /// snapshot y el commit vuelven a usar la selección/caret vigentes
    /// ([`TextEditState::set_composition`] es la ruta anclada).
    pub fn set_preedit(&mut self, text: String, cursor: Option<(usize, usize)>) {
        self.composition_range = None;
        self.preedit = Some(Preedit { text, cursor });
    }

    /// Confirma la composición IME: inserta `text` UNA vez y limpia
    /// preedit **y** rango explícito.
    ///
    /// # Rango
    ///
    /// * Si hay un rango explícito (`set_composition`), este método sustituye
    ///   EXACTAMENTE ese rango de chars confirmados, aunque el caret o la
    ///   selección se hayan movido después de iniciar la composición. El
    ///   resultado deja el caret tras el texto insertado y sin selección.
    /// * Sin rango explícito (composición legada `set_preedit` o composición
    ///   ya invalidada por una edición externa), usa el camino histórico de
    ///   [`TextEditState::insert_str`]: selección ordenada o caret colapsado.
    ///   Así nunca reutiliza offsets stale.
    /// * Una edición del texto confirmado durante la composición la invalida
    ///   (preedit y rango se limpian); un `commit` posterior sigue el camino
    ///   legado y no aplica el rango antiguo.
    ///
    /// # Normalización vs. snapshot
    ///
    /// [`TextEditState::composition_presentation`] muestra el preedit CRUDO
    /// (conserva `\r`/`\n`), mientras que este método pasa `text` por la MISMA
    /// normalización que [`TextEditState::insert_str`]: single-line convierte
    /// `\n`/`\r` en espacio; multilínea normaliza CRLF/CR a `\n`. La
    /// diferencia es intencional y temporal (el render de composición aún no
    /// define su normalización); igualar snapshot e inserción alteraría el
    /// contrato histórico de `insert_str`.
    pub fn commit_preedit(&mut self, text: String) {
        let range = self.composition_range.take();
        self.preedit = None;
        match range {
            Some((start, end)) => {
                let sanitized = self.sanitize_for_mode(&text);
                let sanitized =
                    self.input_filter
                        .filter_insertion(&self.text, (start, end), &sanitized);
                self.replace_char_range(start, end, &sanitized);
            }
            None => self.insert_str(&text),
        }
    }

    /// Confirma la composición activa antes de aplicar una tecla.
    ///
    /// Android entrega las teclas del IME como `KeyEvent` aunque haya un
    /// preedit activo: el texto en composición YA está en el buffer del
    /// editor, así que la tecla actúa DESPUÉS de confirmarlo (equivale a
    /// `finishComposingText` + tecla).
    ///
    /// * Composición de Android (rango explícito): se confirma EN SU SITIO
    ///   ([`Self::finish_composition_in_place`]). El IME marca como compuesta
    ///   la palabra que toca el cursor aunque nadie la esté escribiendo; la
    ///   tecla debe actuar donde se ve el cursor, no al final de esa palabra.
    /// * Composición de escritorio (sin rango): se inserta y el caret queda
    ///   detrás, como siempre.
    pub(crate) fn commit_composition_for_key(&mut self) {
        if self.finish_composition_in_place() {
            return;
        }
        if let Some(preedit) = self.preedit.take() {
            self.commit_preedit(preedit.text);
        }
    }

    /// Selección que se VE, `(ancla, caret)` en chars de presentación: con el
    /// cursor del IME, la suya; si no, la confirmada proyectada.
    fn presented_selection(&self) -> (usize, usize) {
        let confirmed = self.anchored_selection();
        let Some(preedit) = &self.preedit else {
            return confirmed;
        };
        if let (Some((start, _)), Some((from, to))) = (
            self.composition_range,
            normalize_cursor_chars(&preedit.text, preedit.cursor),
        ) {
            return (start + from, start + to);
        }
        self.composition_presentation().map_or(confirmed, |view| {
            view.cursor().unwrap_or_else(|| {
                (
                    view.presentation_index(confirmed.0),
                    view.presentation_index(confirmed.1),
                )
            })
        })
    }

    /// `true` si la composición solo MARCA texto ya confirmado: confirmarla no
    /// cambiaría nada (lo que deja `setComposingRegion`).
    pub(crate) fn composition_is_marking(&self) -> bool {
        let (Some((start, end)), Some(preedit)) = (self.composition_range, &self.preedit) else {
            return false;
        };
        self.text[self.byte_of_char(start)..self.byte_of_char(end)] == preedit.text
    }

    /// ¿El cursor que se VE está al principio, sin selección y sin texto a
    /// medio componer? Decide `on_backspace_at_start`.
    pub(crate) fn is_at_start_for_key(&self) -> bool {
        (self.preedit.is_none() || self.composition_is_marking())
            && self.presented_selection() == (0, 0)
    }

    /// Termina la composición de rango explícito conservando el caret y la
    /// selección que se ven, con su dirección (`finishComposingText`).
    ///
    /// Devuelve `false`, sin tocar nada, si no hay composición de rango
    /// explícito. El texto pasa por la normalización y el [`InputFilter`] de
    /// [`Self::commit_preedit`]; los índices interiores se reubican contando lo
    /// que cada prefijo conserva.
    pub(crate) fn finish_composition_in_place(&mut self) -> bool {
        let (Some((start, end)), Some(preedit)) = (self.composition_range, &self.preedit) else {
            return false;
        };
        let (anchor, caret) = self.presented_selection();
        let (from, to) = (self.byte_of_char(start), self.byte_of_char(end));
        if self.text[from..to] == preedit.text {
            self.invalidate_composition();
            self.set_selection(anchor, caret);
            return true;
        }
        let raw = preedit.text.clone();
        let raw_chars = raw.chars().count();
        let accept = |piece: &str| {
            let piece = self.sanitize_for_mode(piece);
            self.input_filter
                .filter_insertion(&self.text, (start, end), &piece)
        };
        let committed = accept(&raw);
        let committed_chars = committed.chars().count();
        let map = |index: usize| {
            if index <= start {
                index
            } else if index >= start + raw_chars {
                index - raw_chars + committed_chars
            } else {
                let prefix = &raw[..char_to_byte(&raw, index - start)];
                start + accept(prefix).chars().count().min(committed_chars)
            }
        };
        // Sin cursor declarado y con el caret pegado a la composición, el caret
        // va detrás de lo confirmado: el IME que lo quiere en un borde lo dice.
        let undeclared = preedit.cursor.is_none()
            && self.anchor.is_none()
            && (start..=end).contains(&self.cursor);
        let (anchor, caret) = if undeclared {
            (start + committed_chars, start + committed_chars)
        } else {
            (map(anchor), map(caret))
        };
        self.invalidate_composition();
        self.replace_char_range(start, end, &committed);
        self.set_selection(anchor, caret);
        true
    }

    /// Texto de la selección que se ve, sin tocar la composición.
    fn presented_selected_text(&self) -> Option<String> {
        let (anchor, caret) = self.presented_selection();
        let (start, end) = (anchor.min(caret), anchor.max(caret));
        if start == end {
            return None;
        }
        let view = self.composition_presentation();
        let text = view.as_ref().map_or(self.text.as_str(), |view| view.text());
        Some(text[char_to_byte(text, start)..char_to_byte(text, end)].to_owned())
    }

    /// Descarta la composición en curso (IME cancelado/deshabilitado) sin
    /// insertar nada.
    ///
    /// Limpia tanto el preedit como un eventual rango explícito. El texto
    /// confirmado, el caret y la selección quedan EXACTAMENTE como estaban
    /// antes del preedit (los updates de preedit nunca los mutaron).
    pub fn clear_preedit(&mut self) {
        self.preedit = None;
        self.composition_range = None;
    }

    /// Snapshot de presentación de la composición IME, o `None` sin preedit.
    ///
    /// Construye un [`CompositionPresentation`] SIN mutar el estado:
    /// [`Self::text`] sigue siendo el texto confirmado y el caret/selección
    /// del modelo no cambian. El snapshot sustituye visualmente el rango
    /// reemplazado por el preedit y ofrece los mapeos de índices char
    /// confirmado ↔ presentación.
    ///
    /// El rango reemplazado es el **explícito** de
    /// [`TextEditState::set_composition`] si existe (aunque caret/selección se
    /// hayan movido después); sin rango explícito usa la selección ordenada o,
    /// sin selección, el caret colapsado (compatibilidad legada con
    /// [`TextEditState::set_preedit`]). Una edición del texto confirmado
    /// invalida la composición, así que el snapshot nunca lee offsets stale.
    ///
    /// Un preedit vacío sigue siendo una composición activa: devuelve un
    /// snapshot con `preedit_range` colapsado y `cursor() == None`; no
    /// panickea con bytes de cursor fuera de rango o en medio de un char.
    ///
    /// El preedit se muestra **crudo** (sin la normalización de saltos de
    /// [`TextEditState::insert_str`]); ver
    /// [`TextEditState::commit_preedit`] para esa diferencia intencional.
    #[must_use]
    pub fn composition_presentation(&self) -> Option<CompositionPresentation> {
        let preedit = self.preedit.as_ref()?;
        let confirmed_len = self.char_len();
        let (start, end) = self
            .composition_range
            .unwrap_or_else(|| self.selection().unwrap_or((self.cursor, self.cursor)));
        let start = start.min(confirmed_len);
        let end = end.min(confirmed_len).max(start);
        let start_byte = self.byte_of_char(start);
        let end_byte = self.byte_of_char(end);
        let preedit_chars = preedit.text.chars().count();
        let preedit_range = (start, start + preedit_chars);
        let capacity = self.text.len() - (end_byte - start_byte) + preedit.text.len();
        let mut text = String::with_capacity(capacity);
        text.push_str(&self.text[..start_byte]);
        text.push_str(&preedit.text);
        text.push_str(&self.text[end_byte..]);
        let cursor = normalize_cursor_chars(&preedit.text, preedit.cursor)
            .map(|(cursor_start, cursor_end)| (start + cursor_start, start + cursor_end));
        Some(CompositionPresentation {
            text,
            replaced: (start, end),
            preedit: preedit_range,
            confirmed_len,
            presentation_len: confirmed_len - (end - start) + preedit_chars,
            cursor,
        })
    }

    /// Mapea la tecla a una edición y la aplica. Reglas:
    ///
    /// * `Enter` → [`EditAction::None`] en single-line (contrato histórico: el
    ///   campo lo reserva para `on_enter`); en multilínea inserta exactamente
    ///   un `\n` y devuelve [`EditAction::Changed`].
    /// * `Tab`/`Escape`/`Up`/`Down`/`Other` → [`EditAction::None`] (NO
    ///   consumir). En multilínea el componente con layout intercepta
    ///   Up/Down antes de llegar aquí.
    /// * Con `cmd` o `ctrl` (cualquiera de los dos, cross-platform), char en
    ///   minúsculas: `a` → [`TextEditState::select_all`] +
    ///   [`EditAction::Changed`]; `c` → [`EditAction::Copy`] de la selección
    ///   (o `None` sin selección); `x` → [`EditAction::Cut`] con la selección
    ///   ya borrada (o `None` sin selección); `v` → [`EditAction::Paste`];
    ///   resto → `None`.
    /// * Sin `cmd`/`ctrl` (solo `shift` o nada): `Character(c)` → commit de la
    ///   composición activa (si la hay) y después
    ///   [`TextEditState::insert_str`] + `Changed`; Backspace/Delete → su
    ///   operación + `Changed`; ArrowLeft/Right y Home/End → su movimiento
    ///   (con `shift` extendiendo) + `Changed`; resto → `None`.
    /// * En multilínea, `Enter` confirma igualmente el preedit antes de
    ///   insertar el salto, para que el texto en composición no se pierda.
    /// * Con una composición de rango explícito (Android), toda tecla que edita
    ///   o mueve el cursor la confirma primero SIN mover el caret ni la
    ///   selección que se ven; `c` solo la lee. `v` la confirma quien pega
    ///   (`paste_str`), porque puede no haber nada que pegar.
    pub fn apply_key(&mut self, info: &KeyInfo) -> EditAction {
        let modifiers = info.modifiers;
        if modifiers.cmd || modifiers.ctrl {
            return match info.key {
                EngineKey::Character(c) => self.apply_shortcut(c),
                _ => EditAction::None,
            };
        }
        match info.key {
            EngineKey::Character(c) => {
                // Android/IME: la tecla llega con un preedit activo que YA
                // está en el buffer. Confirmarlo primero y insertar después.
                self.commit_composition_for_key();
                self.insert_str(&c.to_string());
                EditAction::Changed
            }
            EngineKey::Backspace => {
                self.finish_composition_in_place();
                self.backspace();
                EditAction::Changed
            }
            EngineKey::Delete => {
                self.finish_composition_in_place();
                self.delete();
                EditAction::Changed
            }
            EngineKey::ArrowLeft => {
                self.finish_composition_in_place();
                self.move_left(modifiers.shift);
                EditAction::Changed
            }
            EngineKey::ArrowRight => {
                self.finish_composition_in_place();
                self.move_right(modifiers.shift);
                EditAction::Changed
            }
            EngineKey::Home => {
                self.finish_composition_in_place();
                self.move_home(modifiers.shift);
                EditAction::Changed
            }
            EngineKey::End => {
                self.finish_composition_in_place();
                self.move_end(modifiers.shift);
                EditAction::Changed
            }
            EngineKey::Enter if self.multiline => {
                // Un Enter = un solo salto, sin importar el `text` que traiga
                // el backend (p. ej. `'\r'` en Android): `insert_str` lo
                // normaliza a `\n`. Como cualquier tecla que inserta texto,
                // confirma antes el preedit activo.
                self.commit_composition_for_key();
                self.insert_str("\n");
                EditAction::Changed
            }
            EngineKey::Enter
            | EngineKey::Tab
            | EngineKey::Escape
            | EngineKey::ArrowUp
            | EngineKey::ArrowDown
            | EngineKey::Other => EditAction::None,
        }
    }

    /// Aplica una combinación con `cmd`/`ctrl`: `a`/`c`/`x`/`v` y nada más.
    fn apply_shortcut(&mut self, c: char) -> EditAction {
        match c.to_ascii_lowercase() {
            'a' => {
                self.finish_composition_in_place();
                self.select_all();
                EditAction::Changed
            }
            'c' => match self.presented_selected_text() {
                Some(text) => EditAction::Copy(text),
                None => EditAction::None,
            },
            'x' => match self.presented_selected_text() {
                Some(text) => {
                    self.finish_composition_in_place();
                    self.delete_selection();
                    EditAction::Cut(text)
                }
                None => EditAction::None,
            },
            'v' => EditAction::Paste,
            _ => EditAction::None,
        }
    }

    /// Texto de la selección activa como copia `String`, si la hay.
    ///
    /// Es el tipo histórico que ya consumen [`TextEditState::apply_key`] y el
    /// portapapeles ([`EditAction::Copy`] / [`EditAction::Cut`]). Si solo se
    /// necesita leer, [`TextEditState::selected_str`] evita la asignación.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        self.selected_str().map(str::to_string)
    }

    /// Pega `text` sobre la selección que se ve.
    pub(crate) fn paste_str(&mut self, text: &str) {
        self.finish_composition_in_place();
        self.insert_str(text);
    }

    /// Vista prestada del texto de la selección activa, si la hay.
    ///
    /// El rango proviene de [`TextEditState::selection`] (siempre ordenado y
    /// en frontera de char); sin selección devuelve `None`.
    #[must_use]
    pub fn selected_str(&self) -> Option<&str> {
        let (start, end) = self.selection()?;
        let start_byte = self.byte_of_char(start);
        let end_byte = self.byte_of_char(end);
        Some(&self.text[start_byte..end_byte])
    }

    /// Borra el rango seleccionado (cursor al inicio del rango) y
    /// deselecciona. Devuelve `false` si no había selección.
    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        self.invalidate_composition();
        self.replace_confirmed_range(start, end, "");
        self.cursor = start;
        self.anchor = None;
        true
    }

    /// Normalización de saltos según el modo, compartida por
    /// [`TextEditState::insert_str`] y el commit con rango explícito. NO
    /// aplica el [`InputFilter`]: para eso está [`Self::normalize_text_for_mode`]
    /// o [`InputFilter::filter_insertion`].
    #[must_use]
    pub(crate) fn sanitize_for_mode(&self, s: &str) -> String {
        if self.multiline {
            normalize_newlines(s)
        } else {
            sanitize_single_line(s)
        }
    }

    /// Normaliza un texto externo con la MISMA política de saltos del modo y
    /// el filtro de entrada vigente (como si se insertara en un campo vacío).
    ///
    /// `pub(crate)` para que `text_input` pueda tolerar diferencias esperadas
    /// entre el shadow de Java (texto crudo) y el modelo normalizado. No muta
    /// el estado.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn normalize_text_for_mode(&self, s: &str) -> String {
        self.input_filter.filter_text(&self.sanitize_for_mode(s))
    }

    /// Invalida una composición activa (preedit + rango explícito).
    ///
    /// Se llama en las mutaciones del texto confirmado para que ni el snapshot
    /// ni el commit reutilicen offsets que ya no describen el texto.
    fn invalidate_composition(&mut self) {
        self.preedit = None;
        self.composition_range = None;
    }

    /// Ordena, clampa y ajusta a grafemas un rango de composición explícito.
    ///
    /// Inicio hacia atrás (`floor`) y fin hacia adelante (`ceil`): un rango
    /// colapsado dentro de un clúster cubre el clúster completo, y nunca se
    /// parte un grafema al confirmar.
    fn normalize_composition_range(&self, replaced: (usize, usize)) -> (usize, usize) {
        let char_len = self.char_len();
        let (first, last) = if replaced.0 <= replaced.1 {
            (replaced.0, replaced.1)
        } else {
            (replaced.1, replaced.0)
        };
        let first = first.min(char_len);
        let last = last.min(char_len);
        let start = snap_grapheme_boundary(&self.text, first);
        let end = snap_grapheme_boundary_forward(&self.text, last);
        (start, end)
    }

    /// Sustituye un rango de chars ya normalizado por `sanitized` (que ya pasó
    /// por la normalización del modo). No toca la composición: el llamador
    /// decide.
    fn replace_char_range(&mut self, start: usize, end: usize, sanitized: &str) {
        let char_len = self.char_len();
        let start = start.min(char_len);
        let end = end.min(char_len).max(start);
        let inserted_chars = sanitized.chars().count();
        self.replace_confirmed_range(start, end, sanitized);
        self.cursor = start + inserted_chars;
        self.anchor = None;
    }

    /// Sustituye `[start, end)` por `text` con la normalización de saltos y el
    /// [`InputFilter`] vigentes. Devuelve cuántos chars quedaron.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub(crate) fn replace_filtered(&mut self, start: usize, end: usize, text: &str) -> usize {
        let text = self.sanitize_for_mode(text);
        let text = self
            .input_filter
            .filter_insertion(&self.text, (start, end), &text);
        self.replace_char_range(start, end, &text);
        text.chars().count()
    }

    /// Primitiva ÚNICA de reemplazo del texto confirmado.
    ///
    /// No toca caret, ancla, preedit ni composición (el llamador decide). Si el
    /// contenido del rango `[start, end)` ya es idéntico a `inserted`, no muta
    /// nada, no registra delta y NO avanza la revisión. Si cambia, sustituye y
    /// avanza la revisión con `wrapping_add`; solo registra
    /// `(start, removed, inserted)` en el buffer reutilizable cuando hay una
    /// operación activa (`recording`, entre `begin_edit` y `finish_edit`).
    /// `start`/`end` son índices de char y se clampan a `0..=char_len`.
    fn replace_confirmed_range(&mut self, start: usize, end: usize, inserted: &str) -> bool {
        let char_len = self.char_len();
        let start = start.min(char_len);
        let end = end.min(char_len).max(start);
        let start_byte = self.byte_of_char(start);
        let end_byte = self.byte_of_char(end);
        if &self.text[start_byte..end_byte] == inserted {
            return false;
        }
        // Sin grabación activa (edición directa fuera de begin/finish) solo se
        // avanza la revisión: no se reserva memoria por delta.
        let removed = if self.recording {
            self.text[start_byte..end_byte].to_owned()
        } else {
            String::new()
        };
        self.text.replace_range(start_byte..end_byte, inserted);
        self.char_len = self.char_len - (end - start) + inserted.chars().count();
        if self.recording {
            self.deltas.push(EditDelta {
                start,
                removed,
                inserted: inserted.to_owned(),
            });
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Número de deltas grabados en la operación en curso (solo tests).
    #[cfg(test)]
    pub(crate) fn delta_count(&self) -> usize {
        self.deltas.len()
    }

    /// Byte en el que empieza el char `char_index`. Con `char_index` fuera de
    /// rango devuelve la longitud del texto, así que nunca panickea.
    fn byte_of_char(&self, char_index: usize) -> usize {
        char_to_byte(&self.text, char_index)
    }
}

impl Default for TextEditState {
    fn default() -> Self {
        Self::new()
    }
}

/// Slice de `text` entre índices de char `[start, end)`; clamp defensivo.
fn char_slice(text: &str, start: usize, end: usize) -> &str {
    let start = start.min(text.chars().count());
    let end = end.min(text.chars().count()).max(start);
    let start_byte = char_to_byte(text, start);
    let end_byte = char_to_byte(text, end);
    &text[start_byte..end_byte]
}

/// Aplica un delta al conjunto de diferencias netas respecto al inicio.
///
/// `chunks` está ordenado por posición original y nunca se solapa. Si el delta
/// cae dentro de un chunk se actualiza su `current`; si cruza chunks o texto
/// intacto se fusionan los afectados (expandiendo a sus bordes) para no perder
/// la correspondencia original↔actual. Coste O(chunks + tamaño del delta).
fn apply_net_delta(chunks: &mut Vec<NetChunk>, delta: &EditDelta, original_len: usize) {
    let start = delta.start;
    let end = start + delta.removed.chars().count();

    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(chunks.len());
    let mut current = 0;
    for chunk in chunks.iter() {
        let len = chunk.current.chars().count();
        spans.push((current, current + len));
        current += len;
    }
    let total_current = current;

    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    for (index, &(chunk_start, chunk_end)) in spans.iter().enumerate() {
        let affected = if start == end {
            chunk_start <= start && start <= chunk_end
        } else {
            (chunk_start < end && chunk_end > start)
                || (chunk_start == chunk_end && chunk_start >= start && chunk_start <= end)
        };
        if affected {
            first.get_or_insert(index);
            last = Some(index);
        }
    }

    let Some(first) = first else {
        let original_start = if let Some(index) = spans.iter().position(|&(cs, _)| cs > start) {
            let shift = spans[index].0 - chunks[index].orig_start;
            start.saturating_sub(shift)
        } else {
            original_len.saturating_sub(total_current.saturating_sub(start))
        };
        if delta.removed != delta.inserted {
            let index = spans
                .iter()
                .position(|&(cs, _)| cs > start)
                .unwrap_or(chunks.len());
            chunks.insert(
                index,
                NetChunk {
                    orig_start: original_start,
                    original: delta.removed.clone(),
                    current: delta.inserted.clone(),
                },
            );
        }
        return;
    };
    let last = last.unwrap();

    let (first_start, first_end) = spans[first];
    let (last_start, last_end) = spans[last];
    let original_start = if start >= first_start {
        chunks[first].orig_start
    } else {
        let shift = first_start - chunks[first].orig_start;
        start.saturating_sub(shift)
    };

    let prefix = if start > first_start {
        char_slice(&chunks[first].current, 0, start - first_start).to_owned()
    } else {
        String::new()
    };
    let suffix = if end < last_end {
        char_slice(
            &chunks[last].current,
            end - last_start,
            last_end - last_start,
        )
        .to_owned()
    } else {
        String::new()
    };

    let mut original = String::new();
    if start < first_start {
        original.push_str(char_slice(&delta.removed, 0, first_start - start));
    }
    original.push_str(&chunks[first].original);
    let mut pos = first_end;
    let mut index = first + 1;
    while index <= last {
        let (chunk_start, chunk_end) = spans[index];
        if chunk_start > pos {
            original.push_str(char_slice(&delta.removed, pos - start, chunk_start - start));
        }
        original.push_str(&chunks[index].original);
        pos = chunk_end;
        index += 1;
    }
    if end > pos {
        original.push_str(char_slice(&delta.removed, pos - start, end - start));
    }

    let mut new_current = prefix;
    new_current.push_str(&delta.inserted);
    new_current.push_str(&suffix);

    chunks.drain(first..=last);
    if original != new_current {
        chunks.insert(
            first,
            NetChunk {
                orig_start: original_start,
                original,
                current: new_current,
            },
        );
    }
}

/// Rango de chars `[start, end)` expandido a fronteras de grafema en `text`.
///
/// `pub(crate)` para `text_input`: preedit y rangos de borrado pueden necesitar
/// la MISMA expansión de grafema sin construir un `TextEditState`.
#[must_use]
pub(crate) fn grapheme_range_in_text(
    text: &str,
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    let char_len = text.chars().count();
    let (first, last) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let first = first.min(char_len);
    let last = last.min(char_len);
    if first == last {
        return None;
    }
    let start = snap_grapheme_boundary(text, first);
    let end = snap_grapheme_boundary_forward(text, last);
    (start < end).then_some((start, end))
}

/// Rango de chars `[start, end)` de la palabra UAX #29 que contiene
/// `char_index`, o del clúster de grafema cuando el segmento no tiene letras.
///
/// Es la lógica PURA que consume [`TextEditState::select_word_at`], extraída
/// para que un consumidor retained-mode de solo lectura (texto seleccionable)
/// aplique exactamente la misma semántica sin construir un [`TextEditState`].
///
/// * `char_index` se CLAMPEA a `0..=char_len`; un índice `>= char_len`
///   inspecciona el último char.
/// * Si el segmento de palabra contiene algún carácter alfanumérico, se
///   devuelve el segmento completo, con inicio redondeado hacia atrás y fin
///   hacia adelante a frontera de grafema.
/// * Fallback (espacios, puntuación, saltos, emoji): devuelve el clúster de
///   grafema que contiene el índice.
/// * Texto vacío devuelve `None`; en cualquier otro caso el rango es
///   `start < end` y está en fronteras de grafema.
#[must_use]
pub(crate) fn word_or_grapheme_range_at(text: &str, char_index: usize) -> Option<(usize, usize)> {
    if let Some(range) = word_range_at(text, char_index) {
        return Some(range);
    }

    let char_len = text.chars().count();
    if char_len == 0 {
        return None;
    }
    // `char_len` inspecciona el último char; el resto, el char exacto.
    let probe = char_index.min(char_len - 1);

    // Fallback: clúster de grafema que contiene `probe`.
    let mut char_start = 0;
    for (_, grapheme) in text.grapheme_indices(true) {
        let char_end = char_start + grapheme.chars().count();
        if probe < char_end {
            return Some((char_start, char_end));
        }
        char_start = char_end;
    }

    // Inalcanzable con la segmentación actual (`probe < char_len` y los
    // grafemas particionan el texto); se devuelve `None` en vez de panickear
    // si una versión futura rompiera ese invariante.
    None
}

/// Rango del segmento de palabra UAX #29 que contiene `char_index`, SOLO si el
/// segmento incluye al menos un carácter alfanumérico.
///
/// Es la rama "palabra" de [`word_or_grapheme_range_at`], expuesta aparte para
/// que un consumidor táctil pueda decidir si un punto cae SOBRE una palabra sin
/// mutar su estado ni aplicar el fallback de grafema. espacios, puntuación,
/// saltos y emoji devuelven `None`; un índice `>= char_len` inspecciona el
/// último char. Los límites del segmento se normalizan al grafema (inicio hacia
/// atrás, fin hacia adelante) para no partir clústeres.
#[must_use]
pub(crate) fn word_range_at(text: &str, char_index: usize) -> Option<(usize, usize)> {
    let char_len = text.chars().count();
    if char_len == 0 {
        return None;
    }
    // `char_len` inspecciona el último char; el resto, el char exacto.
    let probe = char_index.min(char_len - 1);

    let mut char_start = 0;
    for (_, segment) in text.split_word_bound_indices() {
        let char_end = char_start + segment.chars().count();
        if probe < char_end {
            if segment.chars().any(char::is_alphanumeric) {
                let start = snap_grapheme_boundary(text, char_start);
                let end = snap_grapheme_boundary_forward(text, char_end);
                return Some((start, end));
            }
            return None;
        }
        char_start = char_end;
    }

    None
}

/// Byte en el que empieza el char `char_index` de `text`. Con `char_index`
/// fuera de rango devuelve `text.len()`, así que nunca panickea.
fn char_to_byte(text: &str, char_index: usize) -> usize {
    if char_index == 0 {
        return 0;
    }
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Ajusta `char_index` a la frontera de grafema que empieza en o antes de él.
///
/// Si el índice cae dentro de un clúster (acento combinante, emoji ZWJ,
/// modificador de tono...) devuelve el inicio del clúster. `char_index` debe
/// estar en `0..=char_len`.
fn snap_grapheme_boundary(text: &str, char_index: usize) -> usize {
    if char_index == 0 {
        return 0;
    }
    let byte = char_to_byte(text, char_index);
    if byte >= text.len() {
        return text.chars().count();
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.is_boundary(text, 0) {
        Ok(true) => return char_index,
        Ok(false) => {
            let mut prev = GraphemeCursor::new(byte, text.len(), true);
            if let Ok(Some(boundary)) = prev.prev_boundary(text, 0) {
                return char_index - text[boundary..byte].chars().count();
            }
        }
        Err(_) => {}
    }
    snap_grapheme_boundary_scan(text, char_index)
}

/// Camino lento de [`snap_grapheme_boundary`]: escaneo completo desde 0.
fn snap_grapheme_boundary_scan(text: &str, char_index: usize) -> usize {
    let mut start = 0;
    for cluster in text.graphemes(true) {
        let end = start + cluster.chars().count();
        if char_index < end {
            return start;
        }
        if char_index == end {
            return end;
        }
        start = end;
    }
    start
}

/// Ajusta `char_index` a la frontera de grafema que empieza en o DESPUÉS de él.
///
/// Es el complemento de [`snap_grapheme_boundary`] para el FIN de una
/// selección: si el índice cae dentro de un clúster avanza hasta el final del
/// clúster, en vez de retroceder (retroceder el fin podría dejarlo antes del
/// inicio o perder el clúster completo). `char_index` debe estar en
/// `0..=char_len`.
fn snap_grapheme_boundary_forward(text: &str, char_index: usize) -> usize {
    let byte = char_to_byte(text, char_index);
    if byte >= text.len() {
        return text.chars().count();
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.is_boundary(text, 0) {
        Ok(true) => return char_index,
        Ok(false) => {
            let mut next = GraphemeCursor::new(byte, text.len(), true);
            if let Ok(Some(boundary)) = next.next_boundary(text, 0) {
                return char_index + text[byte..boundary].chars().count();
            }
        }
        Err(_) => {}
    }
    snap_grapheme_boundary_forward_scan(text, char_index)
}

/// Camino lento de [`snap_grapheme_boundary_forward`]: escaneo desde 0.
fn snap_grapheme_boundary_forward_scan(text: &str, char_index: usize) -> usize {
    let mut start = 0;
    for cluster in text.graphemes(true) {
        if char_index <= start {
            return start;
        }
        let end = start + cluster.chars().count();
        if char_index < end {
            return end;
        }
        start = end;
    }
    start
}

/// Remapea una posición de char tras borrar el rango `[start, end)`.
///
/// Las posiciones anteriores o en el inicio no cambian; las posteriores o en
/// el fin se desplazan a la izquierda; las interiores caen al inicio. `start`
/// y `end` son el rango EFECTIVO ya ajustado a grafemas.
fn remap_after_delete(position: usize, start: usize, end: usize) -> usize {
    if position <= start {
        position
    } else if position >= end {
        position - (end - start)
    } else {
        start
    }
}

/// Normaliza el cursor de bytes de un preedit a un rango de **chars** dentro
/// de ese preedit.
///
/// * Cada extremo se clampa a `0..=text.len()` y se ajusta hacia atrás a la
///   frontera de char UTF-8 anterior, así un byte en medio de `ñ`/emoji nunca
///   panickea ni produce una rebanada inválida.
/// * El par se ordena (`inicio <= fin`): el cursor de plataforma no garantiza
///   dirección y aquí solo se usa como rango de presentación.
/// * Preedit vacío → `None` (no hay cursor representable).
fn normalize_cursor_chars(text: &str, cursor: Option<(usize, usize)>) -> Option<(usize, usize)> {
    let (start, end) = cursor?;
    if text.is_empty() {
        return None;
    }
    let start = floor_char_boundary(text, start);
    let end = floor_char_boundary(text, end);
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    Some((
        byte_to_char_index(text, start),
        byte_to_char_index(text, end),
    ))
}

/// Mayor offset `<= byte` que es frontera de char UTF-8 de `text`.
///
/// `byte` se clampa primero a `text.len()`, así los offsets desbordados que
/// reporte una plataforma terminan al final del preedit.
fn floor_char_boundary(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// Índice de char correspondiente a un offset de byte de `text`.
///
/// No indexa `text[..byte]` (que panickearía con un byte en medio de un char):
/// cuenta los chars que empiezan antes del byte, así que un offset inválido
/// equivale a la frontera anterior.
fn byte_to_char_index(text: &str, byte: usize) -> usize {
    text.char_indices()
        .take_while(|(offset, _)| *offset < byte)
        .count()
}

/// Normaliza los finales de línea de `s` a `\n` para el modo multilínea.
///
/// `\r\n` cuenta como UN solo salto (CRLF), igual que en el line-breaking de
/// parley; un `\r` suelto también pasa a `\n`. Los `\n` se conservan.
fn normalize_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Sanea `s` para el modo single-line histórico: cada `\n` y cada `\r` pasa a
/// espacio (un CRLF produce DOS espacios, como antes).
fn sanitize_single_line(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// Nº de chars del clúster de grafema que **empieza** en `char_idx`, o `0` si
/// `char_idx` está al final del texto.
///
/// Segmenta solo el sufijo (`text[byte_idx..]`), así que el coste es O(1) en
/// clústeres además del O(n) de `char_to_byte`, igual que el resto del módulo.
fn grapheme_len_forward(text: &str, char_idx: usize) -> usize {
    let byte_idx = char_to_byte(text, char_idx);
    text[byte_idx..]
        .graphemes(true)
        .next()
        .map_or(0, |cluster| cluster.chars().count())
}

/// Nº de chars del clúster de grafema que **termina** en `char_idx`, o `0` si
/// `char_idx == 0`.
///
/// Recorre `grapheme_indices` hasta el clúster que cubre `byte_idx` para no
/// perder el contexto previo (ZWJ/RI/acentos combinantes que empiezan antes
/// del cursor).
fn grapheme_len_backward(text: &str, char_idx: usize) -> usize {
    let byte_idx = char_to_byte(text, char_idx);
    if byte_idx == 0 {
        return 0;
    }
    for (offset, cluster) in text.grapheme_indices(true) {
        let end = offset + cluster.len();
        if end >= byte_idx {
            // Con el cursor en frontera de clúster, `byte_idx == end` y esto
            // cuenta el clúster entero.
            return cluster[..byte_idx - offset].chars().count();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers};

    fn key_info(key: EngineKey, modifiers: KeyModifiers) -> KeyInfo {
        let text = match key {
            EngineKey::Character(c) => Some(c),
            _ => None,
        };
        KeyInfo {
            key,
            text,
            modifiers,
        }
    }

    fn plain(key: EngineKey) -> KeyInfo {
        key_info(key, KeyModifiers::default())
    }

    fn shifted(key: EngineKey) -> KeyInfo {
        key_info(
            key,
            KeyModifiers {
                shift: true,
                ..KeyModifiers::default()
            },
        )
    }

    fn with_cmd(key: EngineKey) -> KeyInfo {
        key_info(
            key,
            KeyModifiers {
                cmd: true,
                ..KeyModifiers::default()
            },
        )
    }

    #[test]
    fn revision_ignores_caret_selection_preedit_cancel_and_identical_value() {
        let mut state = TextEditState::with_text("abc");
        let revision = state.revision();
        state.move_left(false);
        state.set_selection(0, 2);
        state.set_preedit("ñ".to_string(), None);
        state.clear_preedit();
        assert_eq!(state.revision(), revision);
        state.select_all();
        state.insert_str("abc");
        assert_eq!(state.text(), "abc");
        assert_eq!(state.revision(), revision);
    }

    #[test]
    fn revision_advances_on_insert_delete_replace_and_commit() {
        let mut state = TextEditState::with_text("abc");
        let mut revision = state.revision();
        state.insert_str("x");
        revision = revision.wrapping_add(1);
        assert_eq!(state.revision(), revision);
        state.backspace();
        revision = revision.wrapping_add(1);
        assert_eq!(state.revision(), revision);
        state.set_selection(0, 1);
        state.insert_str("z");
        revision = revision.wrapping_add(1);
        assert_eq!(state.revision(), revision);
        state.set_preedit("ñ".to_string(), None);
        state.commit_preedit("ñ".to_string());
        revision = revision.wrapping_add(1);
        assert_eq!(state.revision(), revision);
        state.set_composition((0, 1), "y".to_string(), None);
        state.commit_preedit("y".to_string());
        revision = revision.wrapping_add(1);
        assert_eq!(state.revision(), revision);
    }

    #[test]
    fn finish_edit_is_false_for_identical_replacement() {
        let mut state = TextEditState::with_text("abc");
        let mark = state.begin_edit();
        state.select_all();
        state.insert_str("abc");
        assert_eq!(state.text(), "abc");
        assert!(!state.finish_edit(&mark));
        assert_eq!(state.delta_count(), 0, "finish_edit vacía el buffer");
    }

    #[test]
    fn finish_edit_is_false_for_composite_operation_returning_to_initial() {
        let mut state = TextEditState::with_text("abc");
        let mark = state.begin_edit();
        assert!(state.delete_char_range(0, 3));
        state.insert_str("abc");
        assert_eq!(state.text(), "abc");
        assert!(!state.finish_edit(&mark));
        assert_eq!(state.delta_count(), 0);

        let mark = state.begin_edit();
        state.insert_str("d");
        assert_eq!(state.text(), "abcd");
        assert!(state.finish_edit(&mark));
        assert_eq!(state.delta_count(), 0);
    }

    #[test]
    fn revision_wraps_and_finish_edit_compares_by_equality() {
        let mut state = TextEditState::with_text("abc");
        state.revision = u64::MAX - 1;
        let mark = state.begin_edit();
        state.insert_str("x");
        assert_eq!(state.revision(), u64::MAX);
        assert!(state.finish_edit(&mark));

        let mark = state.begin_edit();
        state.insert_str("y");
        assert_eq!(state.revision(), 0);
        assert!(state.finish_edit(&mark));
    }

    #[test]
    fn direct_edits_without_begin_edit_do_not_record_deltas() {
        let mut state = TextEditState::new();
        for _ in 0..10_000 {
            state.insert_str("a");
        }
        assert_eq!(state.text().chars().count(), 10_000);
        assert_eq!(
            state.delta_count(),
            0,
            "una edición directa sin begin_edit no acumula deltas"
        );
    }

    #[test]
    fn finish_edit_empties_the_delta_buffer_conserving_capacity() {
        let mut state = TextEditState::with_text("abc");
        let mark = state.begin_edit();
        state.insert_str("x");
        assert_eq!(state.delta_count(), 1);
        assert!(state.finish_edit(&mark));
        assert_eq!(state.text(), "abcx");
        assert_eq!(state.delta_count(), 0, "finish_edit vacía el buffer");

        // Tras cerrar la operación, una edición directa ya no graba.
        state.insert_str("y");
        assert_eq!(state.text(), "abcxy");
        assert_eq!(state.delta_count(), 0);
    }

    fn with_ctrl(key: EngineKey) -> KeyInfo {
        key_info(
            key,
            KeyModifiers {
                ctrl: true,
                ..KeyModifiers::default()
            },
        )
    }

    fn char_key(c: char) -> KeyInfo {
        plain(EngineKey::Character(c))
    }

    /// Verifica los invariantes del estado: cursor en `0..=char_len`, en
    /// frontera de char, y selección ordenada y dentro de rango.
    fn assert_valid(state: &TextEditState) {
        let len = state.text().chars().count();
        assert!(state.cursor() <= len, "cursor fuera de rango");
        assert!(
            state
                .text()
                .is_char_boundary(state.byte_of_char(state.cursor())),
            "cursor en medio de un char"
        );
        if let Some((start, end)) = state.selection() {
            assert!(start <= end, "selección desordenada");
            assert!(end <= len, "selección fuera de rango");
            assert!(state.text().is_char_boundary(state.byte_of_char(start)));
            assert!(state.text().is_char_boundary(state.byte_of_char(end)));
        }
    }

    #[test]
    fn new_starts_empty_without_selection() {
        let state = TextEditState::new();
        assert_eq!(state.text(), "");
        assert_eq!(state.cursor(), 0);
        assert_eq!(state.selection(), None);
        assert_eq!(TextEditState::default().text(), "");
        assert_valid(&state);
    }

    #[test]
    fn with_text_places_cursor_at_end() {
        let state = TextEditState::with_text("jalapeño");
        assert_eq!(state.text(), "jalapeño");
        assert_eq!(state.cursor(), 8);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn typing_ana_inserts_three_chars() {
        let mut state = TextEditState::new();
        for c in ['A', 'n', 'a'] {
            assert_eq!(state.apply_key(&char_key(c)), EditAction::Changed);
            assert_valid(&state);
        }
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.cursor(), 3);
    }

    #[test]
    fn normal_ime_commit_still_replaces_preedit_with_committed_character() {
        let mut state = TextEditState::with_text("x");
        state.set_preedit("´".to_string(), None);
        state.commit_preedit("á".to_string());
        assert_eq!(state.text(), "xá");
        assert_eq!(state.preedit(), None);
        assert_valid(&state);
    }

    #[test]
    fn key_character_confirms_active_preedit_before_insert() {
        // Composición anclada (protocolo Android): "." sobre "4" y tecla '4'.
        let mut state = TextEditState::with_text("4");
        state.set_composition((1, 1), ".".to_string(), None);
        assert_eq!(state.apply_key(&char_key('4')), EditAction::Changed);
        assert_eq!(state.text(), "4.4");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.preedit(), None);
        assert_eq!(state.composition_range(), None);
        assert_valid(&state);

        // Composición legada (`set_preedit`), sin rango explícito.
        let mut legacy = TextEditState::with_text("4");
        legacy.set_preedit(".".to_string(), None);
        legacy.apply_key(&char_key('4'));
        assert_eq!(legacy.text(), "4.4");
        assert_eq!(legacy.preedit(), None);
        assert_valid(&legacy);

        // Digits descarta el "." del preedit y conserva la tecla posterior.
        let mut digits = TextEditState::with_text("4");
        digits.set_input_filter(InputFilter::Digits);
        digits.set_composition((1, 1), ".".to_string(), None);
        digits.apply_key(&char_key('4'));
        assert_eq!(digits.text(), "44");
        assert_eq!(digits.preedit(), None);
        assert_valid(&digits);

        // Decimal acepta el "." confirmado y el dígito posterior.
        let mut decimal = TextEditState::with_text("4");
        decimal.set_input_filter(InputFilter::Decimal);
        decimal.set_composition((1, 1), ".".to_string(), None);
        decimal.apply_key(&char_key('4'));
        assert_eq!(decimal.text(), "4.4");
        assert_eq!(decimal.preedit(), None);
        assert_valid(&decimal);

        // Multilínea: Enter también confirma el preedit antes del salto.
        let mut multiline = TextEditState::with_text_multiline("4");
        multiline.set_composition((1, 1), ".".to_string(), None);
        multiline.apply_key(&plain(EngineKey::Enter));
        assert_eq!(multiline.text(), "4.\n");
        assert_eq!(multiline.preedit(), None);
        assert_valid(&multiline);
    }

    #[test]
    fn backspace_removes_previous_char() {
        let mut state = TextEditState::with_text("Ana");
        state.backspace();
        assert_eq!(state.text(), "An");
        assert_eq!(state.cursor(), 2);
        assert_valid(&state);
    }

    #[test]
    fn backspace_and_delete_at_limits_do_not_panic() {
        let mut state = TextEditState::new();
        state.backspace();
        state.delete();
        assert_eq!(state.text(), "");
        assert_eq!(state.cursor(), 0);
        assert_valid(&state);

        let mut state = TextEditState::with_text("añ");
        state.move_home(false);
        state.backspace();
        assert_eq!(state.text(), "añ");
        assert_eq!(state.cursor(), 0);
        assert_valid(&state);

        state.move_end(false);
        state.delete();
        assert_eq!(state.text(), "añ");
        assert_eq!(state.cursor(), 2);
        assert_valid(&state);
    }

    #[test]
    fn arrow_left_then_insert_in_the_middle() {
        let mut state = TextEditState::with_text("Ana");
        assert_eq!(
            state.apply_key(&plain(EngineKey::ArrowLeft)),
            EditAction::Changed
        );
        assert_eq!(state.cursor(), 2);
        state.apply_key(&char_key('X'));
        assert_eq!(state.text(), "AnXa");
        assert_eq!(state.cursor(), 3);
        assert_valid(&state);
    }

    #[test]
    fn shift_left_selection_is_replaced_by_insert() {
        let mut state = TextEditState::with_text("Ana");
        state.apply_key(&shifted(EngineKey::ArrowLeft));
        assert_eq!(state.selection(), Some((2, 3)));
        state.apply_key(&char_key('z'));
        assert_eq!(state.text(), "Anz");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn cmd_a_then_typing_replaces_everything() {
        let mut state = TextEditState::with_text("Ana");
        assert_eq!(
            state.apply_key(&with_cmd(EngineKey::Character('a'))),
            EditAction::Changed
        );
        assert_eq!(state.selection(), Some((0, 3)));
        state.apply_key(&char_key('B'));
        assert_eq!(state.text(), "B");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);
    }

    #[test]
    fn ctrl_a_also_selects_all() {
        let mut state = TextEditState::with_text("Ana");
        assert_eq!(
            state.apply_key(&with_ctrl(EngineKey::Character('a'))),
            EditAction::Changed
        );
        assert_eq!(state.selection(), Some((0, 3)));
    }

    #[test]
    fn cmd_c_without_selection_returns_none() {
        let mut state = TextEditState::with_text("Ana");
        assert_eq!(
            state.apply_key(&with_cmd(EngineKey::Character('c'))),
            EditAction::None
        );
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
    }

    #[test]
    fn cmd_c_with_selection_returns_copy_and_keeps_state() {
        let mut state = TextEditState::with_text("Ana");
        state.select_all();
        assert_eq!(
            state.apply_key(&with_cmd(EngineKey::Character('c'))),
            EditAction::Copy("Ana".to_string())
        );
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.selection(), Some((0, 3)));
    }

    #[test]
    fn cmd_x_with_selection_cuts_and_clears() {
        let mut state = TextEditState::with_text("Ana");
        state.select_all();
        assert_eq!(
            state.apply_key(&with_cmd(EngineKey::Character('x'))),
            EditAction::Cut("Ana".to_string())
        );
        assert_eq!(state.text(), "");
        assert_eq!(state.cursor(), 0);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn cmd_x_without_selection_returns_none() {
        let mut state = TextEditState::with_text("Ana");
        assert_eq!(
            state.apply_key(&with_cmd(EngineKey::Character('x'))),
            EditAction::None
        );
        assert_eq!(state.text(), "Ana");
    }

    #[test]
    fn cmd_v_returns_paste_without_mutating() {
        let mut state = TextEditState::with_text("Ana");
        assert_eq!(
            state.apply_key(&with_cmd(EngineKey::Character('v'))),
            EditAction::Paste
        );
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
    }

    #[test]
    fn enter_tab_escape_up_down_are_not_consumed() {
        let mut state = TextEditState::with_text("Ana");
        for key in [
            EngineKey::Enter,
            EngineKey::Tab,
            EngineKey::Escape,
            EngineKey::ArrowUp,
            EngineKey::ArrowDown,
            EngineKey::Other,
        ] {
            assert_eq!(state.apply_key(&plain(key)), EditAction::None);
        }
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.cursor(), 3);
        assert_valid(&state);
    }

    #[test]
    fn enye_inserts_one_char_and_advances_one() {
        let mut state = TextEditState::new();
        assert_eq!(state.apply_key(&char_key('ñ')), EditAction::Changed);
        assert_eq!(state.text(), "ñ");
        assert_eq!(state.text().len(), 2);
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.text().chars().count(), 1);
        assert_valid(&state);
    }

    #[test]
    fn insert_str_sanitizes_newlines() {
        let mut state = TextEditState::new();
        state.insert_str("a\nb\rc");
        assert_eq!(state.text(), "a b c");
        assert_eq!(state.cursor(), 5);
        assert_valid(&state);
    }

    /// El modo single-line es el default y conserva EXACTAMENTE el contrato
    /// histórico: `Enter` no se consume y CRLF produce dos espacios.
    #[test]
    fn single_line_enter_remains_unconsumed_and_crlf_is_two_spaces() {
        let mut state = TextEditState::new();
        assert!(!state.is_multiline());
        assert_eq!(state.apply_key(&plain(EngineKey::Enter)), EditAction::None);
        state.insert_str("a\r\nb");
        assert_eq!(state.text(), "a  b", "CRLF single-line: dos espacios");
        assert_eq!(state.cursor(), 4);
        assert_valid(&state);
    }

    #[test]
    fn multiline_enter_inserts_exactly_one_newline() {
        let mut state = TextEditState::with_text_multiline("a");
        assert!(state.is_multiline());
        assert_eq!(
            state.apply_key(&plain(EngineKey::Enter)),
            EditAction::Changed
        );
        assert_eq!(state.text(), "a\n");
        assert_eq!(state.cursor(), 2);
        assert_valid(&state);
    }

    #[test]
    fn multiline_normalizes_crlf_and_cr_on_insert() {
        let mut state = TextEditState::new_multiline();
        state.insert_str("a\r\nb\rc\nd");
        assert_eq!(state.text(), "a\nb\nc\nd", "un salto por fin de línea");
        assert_eq!(state.cursor(), 7);
        assert!(!state.text().contains('\r'), "nunca queda un CR");
        assert_valid(&state);

        let state = TextEditState::with_text_multiline("x\r\ny\rz");
        assert_eq!(state.text(), "x\ny\nz");
        assert_eq!(state.cursor(), 5);
        assert_valid(&state);
    }

    #[test]
    fn multiline_commit_and_paste_preserve_newlines_and_graphemes() {
        let mut state = TextEditState::new_multiline();
        state.set_preedit("ignorado".to_string(), None);
        state.commit_preedit("a\r\nb".to_string());
        assert_eq!(state.text(), "a\nb");
        assert!(state.preedit().is_none());
        assert_valid(&state);

        // Pegar también pasa por `insert_str`: normaliza finales y conserva
        // los clústeres de grafema (familia ZWJ + modificador de tono).
        state.insert_str("\n👍🏻\r\n👨‍👩‍👧‍👦");
        assert_eq!(state.text(), "a\nb\n👍🏻\n👨‍👩‍👧‍👦");
        assert_valid(&state);

        // Un backspace por clúster extendido: la familia ZWJ se borra ENTERA,
        // pero el `\n` y el emoji 👍🏻 que la preceden siguen siendo unidades
        // distintas.
        state.backspace();
        assert_eq!(
            state.text(),
            "a\nb\n👍🏻\n",
            "el primer backspace borra sólo la familia ZWJ"
        );
        assert_valid(&state);

        state.backspace();
        assert_eq!(
            state.text(),
            "a\nb\n👍🏻",
            "el segundo backspace borra el \\n, NO el emoji"
        );
        assert_valid(&state);

        state.backspace();
        assert_eq!(
            state.text(),
            "a\nb\n",
            "el tercer backspace borra el clúster 👍🏻 completo"
        );
        assert_valid(&state);

        state.backspace();
        assert_eq!(state.text(), "a\nb", "el cuarto backspace borra el \\n");
        assert_valid(&state);
    }

    #[test]
    fn multiline_backspace_and_delete_remove_newline() {
        let mut state = TextEditState::with_text_multiline("a\nb");
        assert_eq!(state.cursor(), 3);
        state.set_cursor_at_char(2);
        assert_eq!(
            state.apply_key(&plain(EngineKey::Backspace)),
            EditAction::Changed
        );
        assert_eq!(state.text(), "ab");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);

        let mut state = TextEditState::with_text_multiline("a\nb");
        state.set_cursor_at_char(1);
        assert_eq!(
            state.apply_key(&plain(EngineKey::Delete)),
            EditAction::Changed
        );
        assert_eq!(state.text(), "ab");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);
    }

    #[test]
    fn set_cursor_at_char_extend_preserves_or_collapses_anchor() {
        let mut state = TextEditState::with_text_multiline("a\nb\nc");
        // PRECONDICIÓN: el constructor deja el cursor al final (5). Para
        // observar "extender desde el inicio" se coloca el cursor en 0 ANTES
        // de extender; la semántica de extend ancla en el cursor ACTUAL y no
        // se cambia.
        state.set_cursor_at_char(0);
        state.set_cursor_at_char_extend(5, true);
        assert_eq!(state.selection(), Some((0, 5)), "sin ancla previa: fija 0");
        state.set_cursor_at_char_extend(2, true);
        assert_eq!(
            state.selection(),
            Some((0, 2)),
            "extiende conservando el ancla"
        );
        state.set_cursor_at_char_extend(4, false);
        assert_eq!(state.cursor(), 4);
        assert_eq!(state.selection(), None, "sin extend colapsa");
        state.set_cursor_at_char_extend(usize::MAX, true);
        assert_eq!(state.cursor(), 5, "clamp a char_len");
        assert_eq!(state.selection(), Some((4, 5)));
        assert_valid(&state);
    }

    #[test]
    fn insert_str_replaces_selection() {
        let mut state = TextEditState::with_text("Ana");
        state.select_all();
        state.insert_str("xy");
        assert_eq!(state.text(), "xy");
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn selection_is_always_ordered() {
        let mut state = TextEditState::with_text("abc");
        state.move_end(false);
        state.move_left(true);
        state.move_left(true);
        assert_eq!(state.selection(), Some((1, 3)));
        state.move_right(true);
        assert_eq!(state.selection(), Some((2, 3)));
        state.move_left(true);
        state.move_left(true);
        assert_eq!(state.selection(), Some((0, 3)));
        state.move_home(true);
        assert_eq!(state.selection(), Some((0, 3)));
        // Semántica de ancla estándar: con anchor=3 y cursor=0 (selección
        // invertida), `move_end(true)` extiende el cursor hasta el ancla (3),
        // colapsando la selección -> None (igual que Shift+End en editores
        // reales cuando el cursor ya cruzó el ancla).
        state.move_end(true);
        assert_eq!(state.selection(), None);
        // `select_all` re-fija anchor=0 / cursor=char_len: la selección completa
        // y ordenada (0, 3) sigue siendo representable.
        state.select_all();
        assert_eq!(state.selection(), Some((0, 3)));
        assert_valid(&state);
    }

    #[test]
    fn moves_without_extend_collapse_selection() {
        let mut state = TextEditState::with_text("abcde");
        state.move_end(false);
        state.move_left(true);
        state.move_left(true);
        assert_eq!(state.selection(), Some((3, 5)));

        state.move_left(false);
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);

        state.move_end(false);
        state.move_left(true);
        state.move_left(true);
        state.move_right(false);
        assert_eq!(state.cursor(), 5);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn backspace_with_selection_deletes_whole_range() {
        let mut state = TextEditState::with_text("abcde");
        state.move_end(false);
        state.move_left(true);
        state.move_left(true);
        assert_eq!(state.selection(), Some((3, 5)));
        state.backspace();
        assert_eq!(state.text(), "abc");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn delete_with_selection_deletes_whole_range() {
        let mut state = TextEditState::with_text("abcde");
        state.move_end(false);
        state.move_left(true);
        state.move_left(true);
        assert_eq!(state.selection(), Some((3, 5)));
        state.delete();
        assert_eq!(state.text(), "abc");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn deselect_keeps_cursor() {
        let mut state = TextEditState::with_text("abc");
        state.select_all();
        assert_eq!(state.selection(), Some((0, 3)));
        state.deselect();
        assert_eq!(state.selection(), None);
        assert_eq!(state.cursor(), 3);
        assert_valid(&state);
    }

    #[test]
    fn select_all_on_empty_text_has_no_selection() {
        let mut state = TextEditState::new();
        state.select_all();
        assert_eq!(state.selection(), None);
        assert_eq!(state.cursor(), 0);
        assert_valid(&state);
    }

    #[test]
    fn set_cursor_at_char_clamps() {
        // Texto multibyte: el índice es de CHAR, no de byte.
        let mut state = TextEditState::with_text("jalapeño");
        assert_eq!(state.cursor(), 8);

        state.set_cursor_at_char(3);
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert_valid(&state);

        // Un índice DESBORDADO se clampa al final (nunca panickea).
        state.set_cursor_at_char(usize::MAX);
        assert_eq!(state.cursor(), 8, "clamp a char_len");
        assert_valid(&state);

        // 0 es el inicio; y el índice exacto vuelve a moverse.
        state.set_cursor_at_char(0);
        assert_eq!(state.cursor(), 0);
        state.set_cursor_at_char(5);
        assert_eq!(state.cursor(), 5);
        assert_valid(&state);

        // COLAPSA la selección: con `select_all` previo, el cursor pedido
        // gana y el ancla desaparece.
        state.select_all();
        assert_eq!(state.selection(), Some((0, 8)));
        state.set_cursor_at_char(2);
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
        assert_valid(&state);

        // Texto vacío: cualquier índice cae en 0.
        let mut empty = TextEditState::new();
        empty.set_cursor_at_char(7);
        assert_eq!(empty.cursor(), 0);
        assert_eq!(empty.selection(), None);
        assert_valid(&empty);
    }

    #[test]
    fn home_and_end_move_and_extend() {
        let mut state = TextEditState::with_text("abc");
        state.apply_key(&plain(EngineKey::Home));
        assert_eq!(state.cursor(), 0);
        state.apply_key(&shifted(EngineKey::End));
        assert_eq!(state.selection(), Some((0, 3)));
        state.apply_key(&plain(EngineKey::Home));
        assert_eq!(state.cursor(), 0);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn invariants_hold_on_multibyte_text_after_every_operation() {
        let mut state = TextEditState::with_text("jalapeño");
        let keys = [
            plain(EngineKey::ArrowLeft),
            shifted(EngineKey::ArrowLeft),
            plain(EngineKey::ArrowRight),
            shifted(EngineKey::Home),
            shifted(EngineKey::End),
            plain(EngineKey::Backspace),
            plain(EngineKey::Delete),
            char_key('ñ'),
            char_key('é'),
        ];
        for key in keys {
            state.apply_key(&key);
            assert_valid(&state);
        }
        state.select_all();
        assert_valid(&state);
        state.apply_key(&with_cmd(EngineKey::Character('x')));
        assert_valid(&state);
        state.apply_key(&with_cmd(EngineKey::Character('v')));
        assert_valid(&state);
    }

    #[test]
    fn apply_key_never_panics_at_boundaries() {
        let keys = [
            plain(EngineKey::ArrowLeft),
            plain(EngineKey::ArrowRight),
            shifted(EngineKey::ArrowLeft),
            shifted(EngineKey::ArrowRight),
            plain(EngineKey::Home),
            plain(EngineKey::End),
            plain(EngineKey::Backspace),
            plain(EngineKey::Delete),
            plain(EngineKey::Enter),
            plain(EngineKey::Tab),
            plain(EngineKey::Escape),
            plain(EngineKey::ArrowUp),
            plain(EngineKey::ArrowDown),
            plain(EngineKey::Other),
            with_cmd(EngineKey::Character('a')),
            with_cmd(EngineKey::Character('c')),
            with_cmd(EngineKey::Character('x')),
            with_cmd(EngineKey::Character('v')),
            with_ctrl(EngineKey::Character('a')),
            char_key('ñ'),
        ];
        for mut state in [
            TextEditState::new(),
            TextEditState::with_text("ñ"),
            TextEditState::with_text("jalapeño"),
        ] {
            for key in keys {
                state.apply_key(&key);
                assert_valid(&state);
            }
        }
    }

    #[test]
    fn insert_str_with_selection_on_multibyte_uses_char_indices() {
        let mut state = TextEditState::with_text("jalapeño");
        state.move_home(false);
        state.move_right(true);
        state.move_right(true);
        assert_eq!(state.selection(), Some((0, 2)));
        state.insert_str("ñ");
        assert_eq!(state.text(), "ñlapeño");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);
    }

    /// Familia ZWJ: 4 emoji unidos por 3 ZWJ = 7 chars, pero un único clúster.
    const FAMILY: &str = "👨‍👩‍👧‍👦";

    #[test]
    fn arrow_moves_by_grapheme() {
        // `👍🏻` = emoji + modificador de tono (2 chars, 1 clúster).
        let mut state = TextEditState::with_text("👍🏻");
        assert_eq!(state.cursor(), 2);
        state.apply_key(&plain(EngineKey::ArrowLeft));
        assert_eq!(state.cursor(), 0);
        state.apply_key(&plain(EngineKey::ArrowRight));
        assert_eq!(state.cursor(), 2);

        let family_len = FAMILY.chars().count();
        assert_eq!(family_len, 7);
        let mut state = TextEditState::with_text(&format!("a{FAMILY}b"));
        assert_eq!(state.cursor(), family_len + 2);
        state.apply_key(&plain(EngineKey::ArrowLeft));
        assert_eq!(state.cursor(), family_len + 1);
        state.apply_key(&plain(EngineKey::ArrowLeft));
        assert_eq!(state.cursor(), 1, "la familia ZWJ se cruza en un paso");
        state.apply_key(&plain(EngineKey::ArrowRight));
        assert_eq!(state.cursor(), family_len + 1);
        assert_valid(&state);
    }

    #[test]
    fn backspace_deletes_whole_grapheme() {
        // `e` + acento combinante: 2 chars, 1 clúster.
        let mut state = TextEditState::with_text("e\u{301}");
        assert_eq!(state.text().chars().count(), 2);
        assert_eq!(
            state.apply_key(&plain(EngineKey::Backspace)),
            EditAction::Changed
        );
        assert_eq!(state.text(), "");
        assert_eq!(state.cursor(), 0);
        assert_valid(&state);

        let mut state = TextEditState::with_text("a👍🏻");
        state.backspace();
        assert_eq!(state.text(), "a");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);

        let mut state = TextEditState::with_text(&format!("x{FAMILY}"));
        state.backspace();
        assert_eq!(state.text(), "x");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);
    }

    #[test]
    fn delete_deletes_whole_grapheme_forward() {
        let mut state = TextEditState::with_text("e\u{301}x");
        state.move_home(false);
        assert_eq!(
            state.apply_key(&plain(EngineKey::Delete)),
            EditAction::Changed
        );
        assert_eq!(state.text(), "x");
        assert_eq!(state.cursor(), 0);
        assert_valid(&state);

        let mut state = TextEditState::with_text(&format!("{FAMILY}a"));
        state.move_home(false);
        state.delete();
        assert_eq!(state.text(), "a");
        assert_eq!(state.cursor(), 0);
        assert_valid(&state);
    }

    #[test]
    fn selection_extends_by_graphemes() {
        let text = format!("ab{FAMILY}");
        let char_len = text.chars().count();
        let family_len = FAMILY.chars().count();
        let mut state = TextEditState::with_text(&text);
        assert_eq!(state.cursor(), char_len);

        state.apply_key(&shifted(EngineKey::ArrowLeft));
        assert_eq!(
            state.selection(),
            Some((char_len - family_len, char_len)),
            "Shift+← selecciona el clúster ZWJ completo"
        );
        let selected: String = state.text().chars().skip(char_len - family_len).collect();
        assert_eq!(selected, FAMILY);

        state.apply_key(&shifted(EngineKey::ArrowLeft));
        assert_eq!(state.selection(), Some((1, char_len)));
        state.apply_key(&shifted(EngineKey::ArrowRight));
        assert_eq!(state.selection(), Some((2, char_len)));
        assert_valid(&state);
    }

    #[test]
    fn preedit_does_not_touch_text_cursor_or_selection() {
        let mut state = TextEditState::with_text("Ana");
        state.set_preedit("ñ".to_string(), Some((0, 2)));
        let preedit = state.preedit().expect("el preedit debe estar registrado");
        assert_eq!(preedit.text, "ñ");
        assert_eq!(preedit.cursor, Some((0, 2)));
        // El texto confirmado, el caret y la selección no cambian.
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);

        // Una nueva composición solo reemplaza el preedit.
        state.set_preedit("ña".to_string(), None);
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.preedit().map(|p| p.text.as_str()), Some("ña"));
        assert_valid(&state);
    }

    #[test]
    fn commit_preedit_inserts_text_and_clears_preedit() {
        let mut state = TextEditState::with_text("A");
        state.set_preedit("ñ".to_string(), Some((0, 2)));
        state.commit_preedit("ña".to_string());
        assert_eq!(state.text(), "Aña");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.preedit(), None);
        assert_valid(&state);
    }

    #[test]
    fn commit_preedit_replaces_selection() {
        let mut state = TextEditState::with_text("abc");
        state.select_all();
        state.set_preedit("x".to_string(), None);
        state.commit_preedit("xyz".to_string());
        assert_eq!(state.text(), "xyz");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert_eq!(state.preedit(), None);
        assert_valid(&state);
    }

    #[test]
    fn clear_preedit_discards_without_inserting() {
        let mut state = TextEditState::with_text("Ana");
        state.set_preedit("ñ".to_string(), None);
        state.clear_preedit();
        assert_eq!(state.preedit(), None);
        assert_eq!(state.text(), "Ana");
        assert_eq!(state.cursor(), 3);
        assert_valid(&state);
    }

    #[test]
    fn commit_preedit_without_active_composition_still_inserts() {
        // Un backend puede emitir `Commit` sin `Preedit` previo (p. ej. pegar
        // desde el teclado del sistema): el texto se inserta igualmente.
        let mut state = TextEditState::new();
        state.commit_preedit("hola".to_string());
        assert_eq!(state.text(), "hola");
        assert_eq!(state.preedit(), None);
        assert_valid(&state);
    }

    #[test]
    fn ascii_unchanged() {
        let mut state = TextEditState::with_text("abc");
        assert_eq!(state.cursor(), 3);
        state.apply_key(&plain(EngineKey::ArrowLeft));
        assert_eq!(state.cursor(), 2);
        state.apply_key(&plain(EngineKey::ArrowLeft));
        assert_eq!(state.cursor(), 1);
        state.apply_key(&plain(EngineKey::ArrowRight));
        assert_eq!(state.cursor(), 2);
        state.apply_key(&plain(EngineKey::Backspace));
        assert_eq!(state.text(), "ac");
        assert_eq!(state.cursor(), 1);
        state.apply_key(&plain(EngineKey::Delete));
        assert_eq!(state.text(), "a");
        assert_eq!(state.cursor(), 1);
        assert_valid(&state);

        let mut state = TextEditState::with_text("abc");
        state.move_home(false);
        state.apply_key(&shifted(EngineKey::ArrowRight));
        assert_eq!(state.selection(), Some((0, 1)));
        assert_valid(&state);
    }

    #[test]
    fn perf_1g_char_len_cache_tracks_emoji_zwj_edits() {
        let mut state = TextEditState::with_text("a👍🏻e\u{301}");
        assert_eq!(state.char_len(), state.text().chars().count());
        state.insert_str("👩‍👩‍👧‍👦");
        assert_eq!(state.char_len(), state.text().chars().count());
        state.backspace();
        assert_eq!(state.char_len(), state.text().chars().count());
        state.set_selection(0, 2);
        state.insert_str("z");
        assert_eq!(state.char_len(), state.text().chars().count());
        let len = state.char_len();
        state.set_selection(0, len);
        state.insert_str("ñ");
        assert_eq!(state.char_len(), state.text().chars().count());
    }

    #[test]
    fn perf_1g_snap_intermediate_cluster_indices_go_to_boundaries() {
        let text = "a👩‍👩‍👧‍👦b";
        assert_eq!(snap_grapheme_boundary(text, 2), 1);
        assert_eq!(snap_grapheme_boundary_forward(text, 2), 8);
        let mut state = TextEditState::with_text(text);
        state.set_selection(2, 2);
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.char_len(), text.chars().count());
    }

    #[test]
    fn set_selection_sets_forward_reverse_and_collapsed() {
        let mut state = TextEditState::with_text("abcdef");

        state.set_selection(1, 4);
        assert_eq!(state.cursor(), 4);
        assert_eq!(state.selection(), Some((1, 4)), "selección hacia delante");

        state.set_selection(5, 2);
        assert_eq!(state.cursor(), 2);
        assert_eq!(
            state.selection(),
            Some((2, 5)),
            "inversa: se conserva la dirección (cursor en el extremo bajo)"
        );

        state.set_selection(3, 3);
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None, "ancla == caret colapsa");
        assert_valid(&state);
    }

    #[test]
    fn set_selection_clamps_to_char_len() {
        let mut state = TextEditState::with_text("añ👩");
        assert_eq!(state.char_len(), 3);

        state.set_selection(usize::MAX, 1);
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.selection(), Some((1, 3)));

        state.set_selection(1, usize::MAX);
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), Some((1, 3)));

        let mut empty = TextEditState::new();
        empty.set_selection(9, 4);
        assert_eq!(empty.cursor(), 0);
        assert_eq!(empty.selection(), None);
        assert_valid(&empty);
    }

    #[test]
    fn set_selection_snaps_to_grapheme_boundaries_and_keeps_direction() {
        // "a👍🏻b": a=0, 👍=1, 🏻=2, b=3; el emoji con tono es UN clúster 1..3.
        let mut state = TextEditState::with_text("a👍🏻b");
        assert_eq!(state.char_len(), 4);

        state.set_selection(2, 0);
        assert_eq!(
            state.selection(),
            Some((0, 1)),
            "el ancla 2 (dentro del emoji) retrocede al inicio del clúster"
        );
        assert_eq!(state.cursor(), 0);

        // Si se hubiera perdido la dirección (ancla ordenada a 0 y caret 1),
        // Shift+→ extendería a (0, 2). Con ancla 1 > caret 0, el movimiento
        // cruza el ancla y colapsa: eso demuestra que la dirección se conservó.
        state.move_right(true);
        assert_eq!(state.selection(), None);

        state.set_selection(0, 2);
        assert_eq!(
            state.selection(),
            Some((0, 1)),
            "el caret 2 (dentro del clúster) también se ajusta"
        );
        state.set_selection(2, 3);
        assert_eq!(state.selection(), Some((1, 3)));
        assert_valid(&state);
    }

    #[test]
    fn set_selection_snaps_family_zwj_cluster() {
        let text = format!("a{FAMILY}b");
        let family_len = FAMILY.chars().count();
        assert_eq!(family_len, 7);
        assert_eq!(text.chars().count(), family_len + 2);
        let mut state = TextEditState::with_text(&text);

        // La familia ocupa el clúster 1..8: ambos índices dentro de él
        // retroceden al inicio y la selección colapsa.
        state.set_selection(4, 3);
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.selection(), None);

        state.set_selection(1, 5);
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.selection(), None);

        // El ancla dentro del clúster y el caret en la frontera siguiente
        // seleccionan la familia completa.
        state.set_selection(4, family_len + 1);
        assert_eq!(state.selection(), Some((1, 1 + family_len)));
        assert_eq!(state.selected_str(), Some(FAMILY));

        // Inversa: ancla tras la familia, caret dentro de ella.
        state.set_selection(family_len + 1, 4);
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.selection(), Some((1, 1 + family_len)));
        assert_valid(&state);
    }

    #[test]
    fn selected_str_and_text_return_ordered_multibyte_selection() {
        let mut state = TextEditState::with_text("añ👩");
        state.set_selection(3, 1);
        assert_eq!(state.selected_str(), Some("ñ👩"));
        assert_eq!(state.selected_text(), Some("ñ👩".to_string()));

        state.set_selection(1, 1);
        assert_eq!(state.selected_str(), None);
        assert_eq!(state.selected_text(), None);

        let empty = TextEditState::new();
        assert_eq!(empty.selected_str(), None);
        assert_eq!(empty.selected_text(), None);
        assert_valid(&state);
    }

    #[test]
    fn word_range_at_only_returns_segments_with_alphanumeric() {
        assert_eq!(word_range_at("hola, mundo", 3), Some((0, 4)));
        assert_eq!(
            word_range_at("hola, mundo", 4),
            None,
            "la coma no es palabra"
        );
        assert_eq!(
            word_range_at("hola, mundo", 5),
            None,
            "el espacio no es palabra"
        );
        assert_eq!(word_range_at("hola, mundo", 6), Some((6, 11)));
        assert_eq!(word_range_at("", 0), None);
        assert_eq!(word_range_at("👍🏻", 0), None, "emoji sin alfanumérico");
    }

    #[test]
    fn select_word_at_ascii_words_and_boundaries() {
        let mut state = TextEditState::with_text("hello world");
        assert_eq!(state.char_len(), 11);

        state.select_word_at(1);
        assert_eq!(state.selection(), Some((0, 5)));
        assert_eq!(state.selected_str(), Some("hello"));

        state.select_word_at(6);
        assert_eq!(state.selection(), Some((6, 11)));
        assert_eq!(state.selected_str(), Some("world"));

        // El final del texto inspecciona el último char: última palabra.
        state.select_word_at(11);
        assert_eq!(state.selection(), Some((6, 11)));

        // Espacio entre palabras: fallback al grafema del espacio.
        state.select_word_at(5);
        assert_eq!(state.selection(), Some((5, 6)));
        assert_eq!(state.selected_str(), Some(" "));
        assert_valid(&state);
    }

    #[test]
    fn select_word_at_punctuation_falls_back_to_grapheme() {
        let mut state = TextEditState::with_text("hola, mundo");
        assert_eq!(state.char_len(), 11);

        state.select_word_at(3);
        assert_eq!(state.selection(), Some((0, 4)), "palabra ASCII");

        state.select_word_at(4);
        assert_eq!(state.selection(), Some((4, 5)));
        assert_eq!(state.selected_str(), Some(","), "la coma, no la palabra");

        state.select_word_at(5);
        assert_eq!(state.selection(), Some((5, 6)));
        assert_eq!(state.selected_str(), Some(" "));

        state.select_word_at(0);
        assert_eq!(state.selection(), Some((0, 4)));
        assert_valid(&state);
    }

    #[test]
    fn select_word_at_spanish_and_text_end() {
        // "canción ñandú": canción=0..7, espacio=7, ñandú=8..13.
        let mut state = TextEditState::with_text("canción ñandú");
        assert_eq!(state.char_len(), 13);

        state.select_word_at(2);
        assert_eq!(state.selection(), Some((0, 7)));
        assert_eq!(state.selected_str(), Some("canción"));

        state.select_word_at(7);
        assert_eq!(state.selection(), Some((7, 8)));

        state.select_word_at(8);
        assert_eq!(state.selection(), Some((8, 13)));
        assert_eq!(state.selected_str(), Some("ñandú"));

        state.select_word_at(13);
        assert_eq!(state.selection(), Some((8, 13)));
        assert_valid(&state);
    }

    #[test]
    fn select_word_at_emoji_and_combining_cluster() {
        // Emoji + modificador de tono: 2 chars, 1 grafema, sin alfanuméricos.
        let mut state = TextEditState::with_text("a👍🏻b");
        state.select_word_at(2);
        assert_eq!(state.selection(), Some((1, 3)));
        assert_eq!(state.selected_str(), Some("👍🏻"));

        // `e` + acento combinante: UAX #29 lo agrupa como palabra (tiene `e`);
        // el espacio siguiente fija el límite del segmento.
        let mut state = TextEditState::with_text("e\u{301} x");
        state.select_word_at(1);
        assert_eq!(state.selection(), Some((0, 2)));
        assert_eq!(state.selected_str(), Some("e\u{301}"));

        // Familia ZWJ: 7 chars, un solo grafema de fallback.
        let mut state = TextEditState::with_text(&format!("{FAMILY}!"));
        state.select_word_at(3);
        let family_len = FAMILY.chars().count();
        assert_eq!(state.selection(), Some((0, family_len)));
        assert_eq!(state.selected_str(), Some(FAMILY));

        // Puntuación al final (índice == char_len → último char).
        state.select_word_at(usize::MAX);
        assert_eq!(state.selection(), Some((family_len, family_len + 1)));
        assert_valid(&state);
    }

    #[test]
    fn select_word_at_empty_text_is_noop() {
        let mut state = TextEditState::new();
        state.select_word_at(0);
        assert_eq!(state.cursor(), 0);
        assert_eq!(state.selection(), None);

        state.select_word_at(usize::MAX);
        assert_eq!(state.cursor(), 0);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn select_word_at_never_splits_prepend_grapheme() {
        // U+0600 ARABIC NUMBER SIGN es Prepend: forma UN clúster con la letra.
        let text = "\u{0600}a";
        assert_eq!(
            grapheme_len_forward(text, 0),
            2,
            "precondición: Prepend + letra es un clúster de 2 chars"
        );

        let mut state = TextEditState::with_text(text);
        // El segmento de palabra puede empezar en la letra; el inicio debe
        // retroceder al grafema para no partir el clúster.
        state.select_word_at(1);
        assert_eq!(
            state.selection(),
            Some((0, 2)),
            "selección expandida al grafema completo"
        );
        assert_eq!(state.selected_str(), Some(text));

        // El fallback por grafema (índice en el Prepend) coincide.
        state.select_word_at(0);
        assert_eq!(state.selection(), Some((0, 2)));
        assert_valid(&state);
    }

    /// El helper extraído debe devolver EXACTAMENTE el mismo rango que
    /// `select_word_at` para palabras, puntuación y clústeres de grafema.
    #[test]
    fn word_or_grapheme_range_matches_select_word_at() {
        for (text, probes) in [
            ("hello world", vec![0, 1, 5, 6, 10, 11, usize::MAX]),
            ("canción ñandú", vec![0, 2, 7, 8, 12, 13]),
            ("hola, mundo", vec![0, 3, 4, 5, 1]),
            ("a👍🏻b", vec![0, 1, 2, 3, 4]),
            ("e\u{301} x", vec![0, 1, 2, 3]),
            ("\u{0600}a", vec![0, 1]),
        ] {
            for probe in probes {
                let expected = {
                    let mut state = TextEditState::with_text(text);
                    state.select_word_at(probe);
                    state.selection()
                };
                assert_eq!(
                    word_or_grapheme_range_at(text, probe),
                    expected,
                    "helper divergió de select_word_at en {text:?}, probe {probe}"
                );
            }
        }
        assert_eq!(word_or_grapheme_range_at("", 0), None);
        assert_eq!(word_or_grapheme_range_at("", usize::MAX), None);
    }

    #[test]
    fn word_or_grapheme_range_is_ordered_and_grapheme_aligned() {
        let range = word_or_grapheme_range_at("a👍🏻b", 2).expect("emoji");
        assert_eq!(range, (1, 3), "incluye el modificador de tono completo");

        let range = word_or_grapheme_range_at("e\u{301} x", 1).expect("combinante");
        assert_eq!(range, (0, 2), "e + acento es un solo grafema/palabra");

        let range = word_or_grapheme_range_at(&format!("{FAMILY}!"), 3).expect("familia");
        assert_eq!(range, (0, FAMILY.chars().count()));
    }

    #[test]
    fn composition_presentation_none_without_preedit() {
        let state = TextEditState::with_text("abc");
        assert!(state.composition_presentation().is_none());
    }

    #[test]
    fn composition_presentation_replaces_selection_without_mutating_state() {
        let mut state = TextEditState::with_text("abcdef");
        state.set_selection(3, 1); // inversa: selección ordenada (1, 3) = "bc"
        state.set_preedit("ñx".to_string(), Some((0, 4)));

        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "añxdef", "sustituye 'bc' por el preedit");
        assert_eq!(view.replaced_range(), (1, 3));
        assert_eq!(view.preedit_range(), (1, 3));
        assert_eq!(
            view.cursor(),
            Some((1, 3)),
            "bytes (0, 4) → clamp a (0, 3) → chars (0, 2) → presentación (1, 3)"
        );

        // Mapeo confirmado → presentación.
        assert_eq!(view.presentation_index(0), 0);
        assert_eq!(view.presentation_index(1), 1);
        assert_eq!(view.presentation_index(2), 2, "dentro del rango oculto");
        assert_eq!(view.presentation_index(3), 3);
        assert_eq!(view.presentation_index(4), 4);
        assert_eq!(view.presentation_index(5), 5);
        assert_eq!(view.presentation_index(6), 6);
        assert_eq!(view.presentation_index(usize::MAX), 6);

        // Mapeo presentación → confirmado.
        assert_eq!(view.confirmed_index(0), 0);
        assert_eq!(view.confirmed_index(1), 1);
        assert_eq!(view.confirmed_index(2), 2, "dentro del preedit");
        assert_eq!(view.confirmed_index(3), 3);
        assert_eq!(view.confirmed_index(4), 4);
        assert_eq!(view.confirmed_index(5), 5);
        assert_eq!(view.confirmed_index(6), 6);
        assert_eq!(view.confirmed_index(usize::MAX), 6);

        // El estado NO cambia: el preedit es solo presentación.
        assert_eq!(state.text(), "abcdef");
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.selection(), Some((1, 3)));
        assert_eq!(state.preedit().map(|p| p.text.as_str()), Some("ñx"));
        assert_valid(&state);
    }

    #[test]
    fn composition_presentation_without_selection_uses_collapsed_caret() {
        let mut state = TextEditState::with_text("ab");
        state.set_cursor_at_char(2);
        state.set_preedit("x".to_string(), None);

        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "abx");
        assert_eq!(view.replaced_range(), (2, 2));
        assert_eq!(view.preedit_range(), (2, 3));
        assert_eq!(view.cursor(), None, "sin cursor de plataforma");
        assert_eq!(view.presentation_index(2), 2);
        assert_eq!(view.confirmed_index(2), 2);
        assert_eq!(view.confirmed_index(3), 2, "fin del preedit → caret");
        assert_eq!(state.text(), "ab");
        assert_eq!(state.cursor(), 2);
        assert_valid(&state);
    }

    #[test]
    fn composition_presentation_empty_preedit_is_safe() {
        let mut state = TextEditState::with_text("abc");
        state.select_all();
        state.set_preedit(String::new(), Some((10, 20)));

        let view = state
            .composition_presentation()
            .expect("un preedit vacío sigue siendo composición");
        assert_eq!(
            view.text(),
            "",
            "la selección se oculta bajo el preedit vacío"
        );
        assert_eq!(view.replaced_range(), (0, 3));
        assert_eq!(view.preedit_range(), (0, 0));
        assert_eq!(view.cursor(), None, "preedit vacío: sin cursor ni panic");
        assert_eq!(view.presentation_index(3), 0);
        assert_eq!(view.confirmed_index(0), 0);
        assert_eq!(state.text(), "abc");
        assert_eq!(state.selection(), Some((0, 3)));
        assert_valid(&state);
    }

    #[test]
    fn composition_presentation_normalizes_invalid_cursor_bytes() {
        let mut state = TextEditState::with_text("ab");
        state.set_cursor_at_char(2);

        // Bytes en medio de un emoji (no frontera UTF-8) y desbordados.
        state.set_preedit("a👍🏻".to_string(), Some((2, 3)));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        // Bytes (2, 3) caen dentro de 👍 → frontera anterior byte 1 → char
        // relativo 1; con el caret confirmed en 2: (1 + 2) = (3, 3).
        assert_eq!(view.cursor(), Some((3, 3)));

        state.set_preedit("a👍🏻".to_string(), Some((usize::MAX, 0)));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(
            view.cursor(),
            Some((2, 5)),
            "clamp al final y ordenado: chars (0, 3) + caret 2"
        );

        // Par invertido: se ordena.
        state.set_preedit("a👍🏻".to_string(), Some((9, 1)));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.cursor(), Some((3, 5)));
        assert_valid(&state);
    }

    #[test]
    fn composition_presentation_multibyte_selection_uses_char_offsets() {
        let mut state = TextEditState::with_text("a👍b"); // chars: a=0, 👍=1, b=2
        state.set_selection(1, 2); // selecciona el emoji
        // "ñ👩": ñ=2 bytes (0..2), 👩=4 bytes (2..6). Cursor en bytes (2, 6).
        state.set_preedit("ñ👩".to_string(), Some((2, 6)));

        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "añ👩b");
        assert_eq!(view.replaced_range(), (1, 2));
        assert_eq!(view.preedit_range(), (1, 3), "2 chars de preedit");
        assert_eq!(
            view.cursor(),
            Some((2, 3)),
            "bytes (2, 6) → chars (1, 2) relativos → presentación (2, 3)"
        );
        assert_eq!(
            view.presentation_index(2),
            3,
            "b confirmada → tras el emoji"
        );
        assert_eq!(view.confirmed_index(3), 2);
        assert_eq!(state.text(), "a👍b");
        assert_eq!(state.selection(), Some((1, 2)));
        assert_valid(&state);
    }

    #[test]
    fn composition_presentation_preedit_larger_than_replaced_range_bounds_mappings() {
        let mut state = TextEditState::with_text("abc");
        state.set_selection(1, 2); // reemplaza 1 char ("b")
        state.set_preedit("ñ👩x".to_string(), None); // 3 chars

        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "añ👩xc");
        assert_eq!(view.replaced_range(), (1, 2));
        assert_eq!(view.preedit_range(), (1, 4));

        let presentation_len = view.text().chars().count();
        let confirmed_len = state.char_len();
        assert_eq!(presentation_len, 5);
        assert_eq!(view.presentation_index(usize::MAX), presentation_len);
        assert_eq!(view.confirmed_index(usize::MAX), confirmed_len);

        // Confirmado → presentación: el char oculto se proyecta al preedit y
        // el sufijo se desplaza por la diferencia (preedit 3 - rango 1).
        assert_eq!(view.presentation_index(0), 0);
        assert_eq!(view.presentation_index(1), 1);
        assert_eq!(view.presentation_index(2), 4);
        assert_eq!(view.presentation_index(3), 5);

        // Presentación → confirmado: todo el preedit cae dentro de (1, 2).
        assert_eq!(view.confirmed_index(0), 0);
        assert_eq!(view.confirmed_index(1), 1);
        assert_eq!(view.confirmed_index(2), 2);
        assert_eq!(view.confirmed_index(3), 2);
        assert_eq!(view.confirmed_index(4), 2);
        assert_eq!(view.confirmed_index(5), 3);

        for index in 0..=presentation_len {
            assert!(view.presentation_index(index) <= presentation_len);
            assert!(view.confirmed_index(index) <= confirmed_len);
        }
        assert_eq!(state.text(), "abc");
        assert_eq!(state.selection(), Some((1, 2)));
        assert_valid(&state);
    }

    #[test]
    fn commit_preedit_inserts_once_and_replaces_the_presentation_range() {
        let mut state = TextEditState::with_text("abcd");
        state.set_selection(1, 3); // "bc"
        state.set_preedit("x".to_string(), None);
        state.set_preedit("ñ".to_string(), Some((0, 2)));
        state.set_preedit("ñz".to_string(), Some((2, 4)));
        assert_eq!(state.text(), "abcd", "los updates de preedit no confirman");
        assert_eq!(state.selection(), Some((1, 3)));
        assert_eq!(
            state
                .composition_presentation()
                .expect("hay un preedit activo")
                .text(),
            "añzd"
        );

        state.commit_preedit("ñz".to_string());
        assert_eq!(
            state.text(),
            "añzd",
            "el texto confirmado se inserta UNA vez"
        );
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert!(state.preedit().is_none());
        assert_valid(&state);
    }

    #[test]
    fn snapshot_shows_raw_preedit_while_commit_normalizes_like_insert_str() {
        let mut single = TextEditState::with_text("ab");
        single.set_preedit("x\ny".to_string(), None);
        let view = single
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(
            view.text(),
            "abx\ny",
            "el snapshot conserva el preedit crudo"
        );
        assert_eq!(single.text(), "ab");
        assert_valid(&single);

        single.commit_preedit("x\ny".to_string());
        assert_eq!(
            single.text(),
            "abx y",
            "single-line normaliza \\n a espacio como insert_str"
        );
        assert!(single.preedit().is_none());
        assert_valid(&single);

        let mut multi = TextEditState::new_multiline();
        multi.insert_str("a");
        multi.set_preedit("x\r\ny".to_string(), Some((0, 4)));
        let view = multi
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "ax\r\ny", "el snapshot conserva CRLF crudo");
        assert_eq!(
            view.cursor(),
            Some((1, 5)),
            "bytes (0, 4) → chars (0, 4) relativos → presentación (1, 5)"
        );
        assert_eq!(multi.text(), "a");
        assert_valid(&multi);

        multi.commit_preedit("x\r\ny".to_string());
        assert_eq!(
            multi.text(),
            "ax\ny",
            "multilínea normaliza CRLF a LF como insert_str"
        );
        assert!(!multi.text().contains('\r'));
        assert!(multi.preedit().is_none());
        assert_valid(&multi);
    }

    #[test]
    fn commit_empty_preedit_deletes_selection_but_cancel_preserves_it() {
        let mut committed = TextEditState::with_text("abc");
        committed.set_selection(1, 2);
        committed.set_preedit("x".to_string(), None);
        committed.commit_preedit(String::new());
        assert_eq!(
            committed.text(),
            "ac",
            "commit vacío sustituye la selección por nada"
        );
        assert_eq!(committed.cursor(), 1);
        assert_eq!(committed.selection(), None);
        assert!(committed.preedit().is_none());
        assert_valid(&committed);

        let mut cancelled = TextEditState::with_text("abc");
        cancelled.set_selection(1, 2);
        cancelled.set_preedit("x".to_string(), None);
        cancelled.clear_preedit();
        assert_eq!(
            cancelled.text(),
            "abc",
            "cancelar no borra ni inserta: conserva el modelo"
        );
        assert_eq!(cancelled.cursor(), 2);
        assert_eq!(cancelled.selection(), Some((1, 2)));
        assert!(cancelled.preedit().is_none());
        assert_valid(&cancelled);
    }

    #[test]
    fn clear_preedit_cancels_and_restores_model_unchanged() {
        let mut state = TextEditState::with_text("abcd");
        state.set_selection(1, 3);
        state.set_preedit("ñ".to_string(), Some((0, 2)));

        state.clear_preedit();
        assert!(state.preedit().is_none());
        assert_eq!(state.text(), "abcd");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), Some((1, 3)));
        assert!(state.composition_presentation().is_none());
        assert_valid(&state);
    }

    #[test]
    fn preedit_updates_never_touch_selection_or_text() {
        let mut state = TextEditState::with_text("abc");
        state.set_selection(2, 0);
        let before = (state.text().to_string(), state.cursor(), state.selection());

        state.set_preedit("x".to_string(), None);
        state.set_preedit("ñ".to_string(), Some((0, 2)));
        state.set_preedit(String::new(), Some((usize::MAX, 0)));

        assert_eq!(
            (state.text().to_string(), state.cursor(), state.selection()),
            before
        );
        assert_valid(&state);
    }

    #[test]
    fn composition_snapshot_range_matches_commit_replacement() {
        // El snapshot usa el rango vigente y `commit_preedit` lo sustituye:
        // si no se mueve caret/selección durante la composición, coinciden.
        let mut state = TextEditState::with_text("abc");
        state.set_selection(1, 2);
        state.set_preedit("ñ".to_string(), None);
        let replaced = state
            .composition_presentation()
            .expect("hay un preedit activo")
            .replaced_range();
        assert_eq!(replaced, (1, 2));
        state.commit_preedit("ñ".to_string());
        assert_eq!(state.text(), "añc");
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
        assert_valid(&state);
    }

    #[test]
    fn set_composition_anchors_explicit_range_without_mutating_confirmed() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((1, 2), "X".to_string(), None);

        assert_eq!(state.text(), "abc");
        assert_eq!(state.cursor(), 3);
        assert_eq!(state.selection(), None);
        assert_eq!(state.composition_range(), Some((1, 2)));
        assert_eq!(state.preedit().map(|p| p.text.as_str()), Some("X"));

        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "aXc");
        assert_eq!(view.replaced_range(), (1, 2));
        assert_eq!(view.preedit_range(), (1, 2));
        assert_eq!(view.cursor(), None);

        state.commit_preedit("X".to_string());
        assert_eq!(state.text(), "aXc", "sustituye el rango explícito UNA vez");
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
        assert_eq!(state.composition_range(), None);
        assert!(state.preedit().is_none());
        assert_valid(&state);
    }

    #[test]
    fn set_composition_normalizes_reverse_clamp_and_zwj_range() {
        let text = format!("a{FAMILY}b");
        let family_len = FAMILY.chars().count();
        let mut state = TextEditState::with_text(&text);

        // Inverso dentro de la familia: (8, 4) → ordenado (4, 8) → floor/ceil (1, 8).
        state.set_composition((family_len + 1, 4), "X".to_string(), None);
        assert_eq!(state.composition_range(), Some((1, 1 + family_len)));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "aXb");
        assert_eq!(view.replaced_range(), (1, 1 + family_len));
        assert_eq!(state.text(), text.as_str(), "el texto confirmado no cambia");

        // Colapsado dentro de la familia: floor inicio / ceil fin = clúster.
        state.set_composition((4, 4), "Y".to_string(), None);
        assert_eq!(state.composition_range(), Some((1, 1 + family_len)));

        // Colapsado en una frontera real: no se expande.
        state.set_composition((1, 1), "W".to_string(), None);
        assert_eq!(state.composition_range(), Some((1, 1)));

        // Inverso y fuera de rango: orden + clamp.
        state.set_composition((usize::MAX, 0), "Z".to_string(), None);
        assert_eq!(state.composition_range(), Some((0, text.chars().count())));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "Z");
        assert_valid(&state);
    }

    #[test]
    fn set_composition_cursor_bytes_are_utf8_and_commit_normalizes() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((1, 2), "ñ👩".to_string(), Some((2, 6)));

        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "añ👩c");
        assert_eq!(view.preedit_range(), (1, 3));
        assert_eq!(
            view.cursor(),
            Some((2, 3)),
            "bytes UTF-8 (2, 6) → chars (1, 2) relativos → (2, 3)"
        );
        assert_eq!(state.text(), "abc");

        // Bytes inválidos/desbordados: normalización silenciosa.
        state.set_composition((1, 2), "ñ👩".to_string(), Some((usize::MAX, 0)));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.cursor(), Some((1, 3)));

        // Snapshot crudo, commit normalizado (single-line).
        state.set_composition((1, 2), "x\ny".to_string(), None);
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(view.text(), "ax\nyc", "snapshot crudo conserva \\n");
        state.commit_preedit("x\ny".to_string());
        assert_eq!(
            state.text(),
            "ax yc",
            "el commit con rango explícito normaliza como insert_str"
        );
        assert_valid(&state);
    }

    #[test]
    fn set_composition_preserves_selection_and_commit_uses_anchored_range() {
        let mut state = TextEditState::with_text("abcdef");
        state.set_selection(0, 6);
        state.set_composition((1, 3), "X".to_string(), None);

        assert_eq!(state.text(), "abcdef");
        assert_eq!(state.cursor(), 6);
        assert_eq!(state.selection(), Some((0, 6)));
        assert_eq!(state.composition_range(), Some((1, 3)));

        // Mover caret/selección no invalida el rango anclado.
        state.set_selection(4, 5);
        assert_eq!(state.composition_range(), Some((1, 3)));
        let view = state
            .composition_presentation()
            .expect("hay un preedit activo");
        assert_eq!(
            view.text(),
            "aXdef",
            "el snapshot ignora la selección movida"
        );
        assert_eq!(view.replaced_range(), (1, 3));
        state.commit_preedit("X".to_string());
        assert_eq!(
            state.text(),
            "aXdef",
            "commit usa el rango anclado, no la selección movida"
        );
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
        assert_eq!(state.composition_range(), None);
        assert_valid(&state);
    }

    #[test]
    fn set_preedit_legacy_clears_explicit_range_and_uses_selection() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((0, 1), "E".to_string(), None);
        assert_eq!(state.composition_range(), Some((0, 1)));

        state.set_selection(1, 2);
        state.set_preedit("L".to_string(), None);
        assert_eq!(state.composition_range(), None, "legado limpia el rango");

        let view = state
            .composition_presentation()
            .expect("hay un preedit legado");
        assert_eq!(view.text(), "aLc");
        assert_eq!(view.replaced_range(), (1, 2));

        state.commit_preedit("L".to_string());
        assert_eq!(state.text(), "aLc");
        assert_eq!(state.cursor(), 2);
        assert_valid(&state);
    }

    #[test]
    fn clear_preedit_clears_explicit_range_without_text_change() {
        let mut state = TextEditState::with_text("abcdef");
        state.set_selection(0, 6);
        state.set_composition((1, 3), "X".to_string(), Some((0, 1)));

        state.clear_preedit();
        assert!(state.preedit().is_none());
        assert_eq!(state.composition_range(), None);
        assert!(state.composition_presentation().is_none());
        assert_eq!(state.text(), "abcdef");
        assert_eq!(state.cursor(), 6);
        assert_eq!(state.selection(), Some((0, 6)));
        assert_valid(&state);
    }

    #[test]
    fn external_text_edit_invalidates_explicit_composition_without_stale_range() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((1, 2), "X".to_string(), None);
        assert_eq!(state.composition_range(), Some((1, 2)));

        state.insert_str("Z");
        assert!(state.preedit().is_none());
        assert_eq!(state.composition_range(), None);
        assert!(state.composition_presentation().is_none());
        assert_eq!(state.text(), "abcZ");

        // El commit posterior NO reutiliza el rango (1, 2): camino legado.
        state.commit_preedit("Q".to_string());
        assert_eq!(state.text(), "abcZQ");
        assert_eq!(state.cursor(), 5);
        assert_valid(&state);

        // `backspace` también invalida al mutar el texto confirmado.
        let mut backspace = TextEditState::with_text("abc");
        backspace.set_composition((1, 2), "X".to_string(), None);
        backspace.backspace();
        assert_eq!(backspace.text(), "ab");
        assert!(backspace.preedit().is_none());
        assert_eq!(backspace.composition_range(), None);
        assert_valid(&backspace);
    }

    #[test]
    fn delete_char_range_unicode_reverse_and_empty() {
        let mut state = TextEditState::with_text("a👍🏻b");
        assert!(state.delete_char_range(1, 2));
        assert_eq!(
            state.text(),
            "ab",
            "el índice dentro del emoji borra el clúster"
        );
        assert_eq!(state.cursor(), 2);
        assert_eq!(state.selection(), None);
        assert_valid(&state);

        // Inicio dentro de `e` + acento combinante: floor al clúster completo.
        let mut state = TextEditState::with_text("ae\u{301}b");
        assert!(state.delete_char_range(2, 3));
        assert_eq!(state.text(), "ab", "el inicio retrocede al grafema");
        assert_eq!(state.cursor(), 2);
        assert_valid(&state);

        let mut state = TextEditState::with_text("abcdef");
        assert!(state.delete_char_range(3, 1), "rango inverso se ordena");
        assert_eq!(state.text(), "adef");
        assert_eq!(state.cursor(), 4);

        assert!(!state.delete_char_range(2, 2), "vacío no cambia nada");
        assert_eq!(state.text(), "adef");
        assert_eq!(state.cursor(), 4);
        assert!(
            !state.delete_char_range(usize::MAX, usize::MAX),
            "clamp a vacío no cambia nada"
        );
        assert_eq!(state.text(), "adef");
        assert_valid(&state);
    }

    #[test]
    fn delete_char_range_remaps_selection_and_collapses() {
        let mut state = TextEditState::with_text("abcdef");
        state.set_selection(2, 5); // "cde"
        assert!(state.delete_char_range(3, 4)); // "d"
        assert_eq!(state.text(), "abcef");
        assert_eq!(state.cursor(), 4);
        assert_eq!(state.selection(), Some((2, 4)), "la selección se remapea");

        let mut state = TextEditState::with_text("abc");
        state.set_selection(1, 2);
        assert!(state.delete_char_range(1, 2));
        assert_eq!(state.text(), "ac");
        assert_eq!(state.cursor(), 1);
        assert_eq!(state.selection(), None, "ancla y cursor colapsan");
        assert_valid(&state);
    }

    #[test]
    fn delete_char_range_invalidates_composition_only_on_success() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((1, 2), "X".to_string(), None);

        assert!(!state.delete_char_range(2, 2));
        assert_eq!(
            state.composition_range(),
            Some((1, 2)),
            "un fallo no invalida ni cambia estado"
        );
        assert!(state.preedit().is_some());

        assert!(state.delete_char_range(0, 1));
        assert_eq!(state.text(), "bc");
        assert!(state.preedit().is_none());
        assert_eq!(state.composition_range(), None);
        assert_valid(&state);
    }

    #[test]
    fn anchored_selection_preserves_direction_for_snapshots() {
        let mut state = TextEditState::with_text("hello");
        state.set_selection(4, 2);
        assert_eq!(state.selection(), Some((2, 4)), "API pública ordenada");
        assert_eq!(
            state.anchored_selection(),
            (4, 2),
            "accessor crate conserva anchor/caret"
        );

        state.deselect();
        assert_eq!(state.anchored_selection(), (2, 2));
    }

    #[test]
    fn duplicate_is_an_independent_transactional_copy() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "X".to_string(), Some((0, 1)));
        let mut working = state.duplicate();
        working.insert_str("Z");
        assert_eq!(state.text(), "hello");
        assert_eq!(state.composition_range(), Some((1, 3)));
        assert!(state.preedit().is_some());
        assert_eq!(working.text(), "helloZ");
        assert!(working.preedit().is_none());
    }

    #[test]
    fn normalize_text_for_mode_matches_commit_policy() {
        let single = TextEditState::new();
        assert_eq!(single.normalize_text_for_mode("a\r\nb"), "a  b");
        let multi = TextEditState::new_multiline();
        assert_eq!(multi.normalize_text_for_mode("a\r\nb\rc"), "a\nb\nc");
    }
}
