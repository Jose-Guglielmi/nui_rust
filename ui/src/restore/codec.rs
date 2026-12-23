//! Formato `NRS`: una captura como bytes independientes del proceso.
//!
//! ```text
//! cabecera  "NRS" · versión '1' a '5' · longitud del cuerpo u32 · CRC-32 u32
//! cuerpo    canal u8 · esquema · app · versión · dueño · [pila] · cantidad · entradas
//! pila      en '2': cantidad, al menos 1; en '3' a '5': cantidad, puede ser 0 ·
//!           páginas, de la raíz a la visible
//! página    nombre de la ruta · instancia · parámetros
//! entrada   ruta · nombre · tipo u8 · edad u8 · valor
//! editor    marcas u8 · base u64 · bytes de la base · (texto | huella u64) ·
//!           ancla · cursor
//! scroll    marcas u8 · desplazamiento 2×f32 · viewport 2×f32 · máximo 2×f32 ·
//!           cantidad u8 · anclas (huella u64 · distancia f32)
//! foco      marcas u8 · proceso u64
//! ```
//!
//! Sin páginas ni editores se escribe siempre `NRS1`, igual que antes de existir
//! la pila; con páginas y sin editores, `NRS2`. Solo una captura con editores
//! (tipos 15 y 16) es `NRS3`, y solo una con scrolls (tipo 17), `NRS4`, que
//! también admite editores. Solo una con el foco de un editor (tipo 18) es
//! `NRS5`, que admite todo lo anterior. Un lector que solo conozca una versión
//! anterior rechaza la nueva en vez de interpretarla mal.
//!
//! El foco es como mucho una entrada, con la ruta del editor y su nombre con
//! U+0003 en lugar de U+0001. La marca 1 indica que el teclado estaba visible;
//! el proceso es una marca aleatoria del proceso que guardó. No lleva texto ni
//! posiciones.
//!
//! En un scroll, la marca 1 indica la modalidad por elemento de referencia y la
//! 2 que sus anclas miden el eje horizontal; sin la 1 no hay anclas. Los
//! flotantes son IEEE 754 little-endian, finitos; el desplazamiento, el viewport
//! y el máximo, entre 0 y `MAX_COORD`, y cada distancia, entre `-MAX_COORD` y
//! `MAX_COORD`. Como mucho `MAX_ANCHORS` anclas, sin huellas repetidas. El
//! nombre de un scroll empieza por U+0002.
//!
//! En un editor, la marca 1 indica que viaja el texto del borrador; si no, va
//! su huella. Ancla y cursor son índices de `char` de ese texto. El nombre de
//! un editor empieza por U+0001 y el de cualquier otro valor no.
//!
//! Los enteros de la cabecera son little-endian; los demás, LEB128 sin bytes de
//! sobra. Un texto es su longitud en bytes y su UTF-8. Las entradas van en orden
//! estricto de (ruta, nombre), y cada ruta se escribe como los bytes que comparte
//! con la anterior más el resto. Una misma captura tiene una sola representación:
//! el lector rechaza las demás.
//!
//! El CRC detecta corrupción accidental. No autentica ni oculta nada.

use std::fmt;

use super::editor::{PREFIX, fingerprint};
use super::focus;
use super::scroll::{self, MAX_ANCHORS, MAX_COORD};
use super::slot::{Data, EditorData, FocusData, Kind, MAX_DEPTH, Scalar, ScrollData, Value};
use super::stack::{self, SavedPage};
use super::{Channel, Config, MAX_CARRIES, MAX_ID, MAX_PATH, SavedEntry, Snapshot};

const MAGIC: &[u8] = b"NRS";
/// Solo valores.
const VALUES_ONLY: u8 = b'1';
/// Valores y pila de navegación.
const WITH_STACK: u8 = b'2';
/// Valores, pila opcional y estado de editores.
const WITH_EDITORS: u8 = b'3';
/// Lo anterior y posiciones de scroll.
const WITH_SCROLLS: u8 = b'4';
/// Lo anterior y el editor enfocado.
const WITH_FOCUS: u8 = b'5';
/// Marca del foco: el teclado estaba visible.
const FOCUS_KEYBOARD: u8 = 1;
/// Marcas de un scroll: guarda anclas y las mide en horizontal.
const SCROLL_ANCHORED: u8 = 1;
const SCROLL_HORIZONTAL: u8 = 2;
/// Marca de un editor: viaja el texto del borrador.
const EDITOR_TEXT: u8 = 1;
/// Posición máxima de un cursor cuyo texto no viaja.
const MAX_POSITION: u64 = u32::MAX as u64;
/// Lo que ocupa un editor además de su texto, como mucho.
const EDITOR_FIXED: usize = 1 + 8 + 10 + 8 + 10 + 10;
const HEADER: usize = 12;
/// Lo que se cuenta por entrada, además de sus textos, en el límite de memoria.
/// Es fijo para que una captura no dependa de la arquitectura.
pub(super) const ENTRY_COST: usize = 96;
/// Entrada más corta posible: prefijo, resto, nombre, tipo, edad y valor.
const MIN_ENTRY: usize = 6;
/// Página más corta posible: un carácter de ruta, instancia y sin parámetros.
const MIN_PAGE: usize = 4;

/// Tamaños máximos de una captura serializada.
///
/// Se aplican tanto al guardar como al leer. Lo que no cabe al guardar se omite
/// y se cuenta; unos bytes que los superan al leer se rechazan enteros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub(super) total: usize,
    pub(super) text: usize,
    pub(super) entries: usize,
    pub(super) memory: usize,
    pub(super) pages: usize,
    pub(super) params: usize,
    pub(super) navigation: usize,
}

impl Default for Limits {
    /// 64 KiB en total, 8 KiB por texto, 4096 valores y 1 MiB ya decodificado.
    /// Para la pila, 100 páginas, 1 KiB de parámetros por página y 16 KiB.
    fn default() -> Self {
        Self {
            total: 64 << 10,
            text: 8 << 10,
            entries: 4096,
            memory: 1 << 20,
            pages: 100,
            params: 1 << 10,
            navigation: 16 << 10,
        }
    }
}

impl Limits {
    /// Bytes de la captura completa, con su cabecera.
    #[must_use]
    pub fn total(mut self, bytes: usize) -> Self {
        self.total = bytes.min(u32::MAX as usize);
        self
    }

    /// Bytes de cada texto. Uno mayor se omite entero; nunca se recorta.
    #[must_use]
    pub fn text(mut self, bytes: usize) -> Self {
        self.text = bytes;
        self
    }

    /// Cantidad de valores.
    #[must_use]
    pub fn entries(mut self, count: usize) -> Self {
        self.entries = count;
        self
    }

    /// Bytes aproximados que ocupa la captura decodificada: textos, rutas y
    /// nombres completos, más 96 por valor.
    #[must_use]
    pub fn memory(mut self, bytes: usize) -> Self {
        self.memory = bytes;
        self
    }

    /// Páginas de la pila. De una más larga se guarda el principio, desde la
    /// raíz; lo mismo ocurre con [`Self::params`] y [`Self::navigation`]: la pila
    /// se corta antes de la primera página que no cabe.
    #[must_use]
    pub fn pages(mut self, count: usize) -> Self {
        self.pages = count;
        self
    }

    /// Bytes de los parámetros de cada página. Nunca se recortan.
    #[must_use]
    pub fn params(mut self, bytes: usize) -> Self {
        self.params = bytes;
        self
    }

    /// Bytes de toda la pila. Salen de [`Self::total`] y se reparten antes que
    /// los valores.
    #[must_use]
    pub fn navigation(mut self, bytes: usize) -> Self {
        self.navigation = bytes;
        self
    }
}

/// Captura serializada y qué quedó fuera de ella.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Encoded {
    /// Captura en formato `NRS1`, o `NRS2` si lleva páginas (`NRS3` con
    /// editores, `NRS4` con scrolls).
    pub bytes: Vec<u8>,
    /// Páginas incluidas.
    pub pages: usize,
    /// Valores incluidos.
    pub entries: usize,
    /// Valores omitidos por tener un texto mayor que [`Limits::text`], o más de
    /// siete `Option` anidados.
    pub oversized: usize,
    /// Valores omitidos porque la captura ya estaba llena.
    pub omitted: usize,
}

impl fmt::Debug for Encoded {
    /// No muestra los bytes: contienen datos de la app.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoded")
            .field("bytes", &self.bytes.len())
            .field("pages", &self.pages)
            .field("entries", &self.entries)
            .field("oversized", &self.oversized)
            .field("omitted", &self.omitted)
            .finish()
    }
}

/// Motivo por el que no se pudo serializar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SaveError {
    /// La generación terminó.
    Closed,
    /// El dueño cambió durante la captura.
    OwnerChanged,
    /// [`Config`] sin nombre de app, o con app, versión o dueño de más de 256
    /// bytes.
    InvalidConfig,
    /// [`Limits::total`] no alcanza ni para una captura vacía.
    LimitTooSmall,
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Closed => "la generación ya terminó",
            Self::OwnerChanged => "el dueño cambió durante la captura",
            Self::InvalidConfig => "falta el nombre de la app, o un dato supera 256 bytes",
            Self::LimitTooSmall => "el límite total no alcanza para una captura vacía",
        })
    }
}

impl std::error::Error for SaveError {}

/// Motivo por el que unos bytes no son una captura válida. No contiene datos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    /// No empieza como una captura, o un dato de la cabecera no es válido.
    InvalidHeader,
    /// Otra versión del formato.
    UnsupportedVersion,
    /// Faltan bytes.
    Truncated,
    /// Un texto, la identidad, el total o la memoria superan su límite.
    TooLarge,
    /// Más valores que [`Limits::entries`].
    TooManyEntries,
    /// Más páginas que [`Limits::pages`].
    TooManyPages,
    /// Una página sin ruta, con una instancia reservada o repetida, o una pila
    /// vacía.
    InvalidStack,
    /// Una longitud no corresponde al contenido, o sobran bytes.
    InvalidLength,
    /// Un texto no es UTF-8, o una ruta contiene caracteres de control.
    InvalidEncoding,
    /// Tipo desconocido.
    InvalidType,
    /// El valor no pertenece a su tipo.
    InvalidValue,
    /// Edad mayor que [`MAX_CARRIES`].
    InvalidAge,
    /// La misma identidad dos veces.
    DuplicateKey,
    /// Entradas fuera de orden.
    InvalidOrder,
    /// Contenido alterado.
    InvalidIntegrity,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidHeader => "no es una captura de restauración",
            Self::UnsupportedVersion => "versión del formato no admitida",
            Self::Truncated => "captura incompleta",
            Self::TooLarge => "la captura supera un límite de tamaño",
            Self::TooManyEntries => "la captura tiene demasiados valores",
            Self::TooManyPages => "la captura tiene demasiadas páginas",
            Self::InvalidStack => "pila de navegación no válida",
            Self::InvalidLength => "longitud no válida",
            Self::InvalidEncoding => "texto no válido",
            Self::InvalidType => "tipo desconocido",
            Self::InvalidValue => "valor fuera de su tipo",
            Self::InvalidAge => "edad no válida",
            Self::DuplicateKey => "identidad repetida",
            Self::InvalidOrder => "entradas fuera de orden",
            Self::InvalidIntegrity => "la comprobación de integridad no coincide",
        })
    }
}

impl std::error::Error for DecodeError {}

// --- Escritura --------------------------------------------------------------

/// Destino de bytes: un buffer, o solo la cuenta de lo que ocuparían.
trait Out {
    fn put(&mut self, bytes: &[u8]);
}

impl Out for Vec<u8> {
    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

struct Count(usize);

impl Out for Count {
    fn put(&mut self, bytes: &[u8]) {
        self.0 += bytes.len();
    }
}

fn put_varint(out: &mut impl Out, mut value: u64) {
    let mut buffer = [0; 10];
    let mut len = 0;
    loop {
        let more = value > 0x7f;
        buffer[len] = (value as u8 & 0x7f) | (u8::from(more) << 7);
        len += 1;
        if !more {
            break;
        }
        value >>= 7;
    }
    out.put(&buffer[..len]);
}

fn put_text(out: &mut impl Out, text: &str) {
    put_varint(out, text.len() as u64);
    out.put(text.as_bytes());
}

/// Bytes que `text` comparte con `previous`, sin cortar un carácter.
fn shared_prefix(previous: &str, text: &str) -> usize {
    let mut shared = (previous.bytes().zip(text.bytes()))
        .take_while(|(a, b)| a == b)
        .count();
    while !text.is_char_boundary(shared) {
        shared -= 1;
    }
    shared
}

fn put_shared(out: &mut impl Out, previous: &str, text: &str) {
    let shared = shared_prefix(previous, text);
    put_varint(out, shared as u64);
    put_text(out, &text[shared..]);
}

fn put_value(out: &mut impl Out, kind: Kind, value: &Value) {
    if kind.depth > 0 {
        out.put(&[value.some]);
    }
    match &value.data {
        Data::Nothing => {}
        Data::Bool(value) => out.put(&[u8::from(*value)]),
        Data::Unsigned(value) => put_varint(out, *value),
        Data::Signed(value) => put_varint(out, ((value << 1) ^ (value >> 63)) as u64),
        Data::Single(value) => out.put(&value.to_bits().to_le_bytes()),
        Data::Double(value) => out.put(&value.to_bits().to_le_bytes()),
        Data::Text(text) => put_text(out, text),
        Data::Editor(editor) => {
            out.put(&[if editor.text.is_some() {
                EDITOR_TEXT
            } else {
                0
            }]);
            out.put(&editor.base.to_le_bytes());
            put_varint(out, editor.base_len);
            match &editor.text {
                Some(text) => put_text(out, text),
                None => out.put(&editor.draft.to_le_bytes()),
            }
            put_varint(out, editor.anchor);
            put_varint(out, editor.caret);
        }
        Data::Scroll(data) => {
            let mut marks = 0;
            if data.anchored {
                marks |= SCROLL_ANCHORED;
            }
            if data.horizontal {
                marks |= SCROLL_HORIZONTAL;
            }
            out.put(&[marks]);
            for pair in [data.offset, data.viewport, data.max] {
                for value in pair {
                    out.put(&value.to_bits().to_le_bytes());
                }
            }
            out.put(&[data.anchors.len() as u8]);
            for (hash, delta) in &data.anchors {
                out.put(&hash.to_le_bytes());
                out.put(&delta.to_bits().to_le_bytes());
            }
        }
        Data::Focus(data) => {
            out.put(&[if data.keyboard { FOCUS_KEYBOARD } else { 0 }]);
            out.put(&data.process.to_le_bytes());
        }
    }
}

/// Lo que ocupa un valor, conocido o solo medido.
pub(super) fn value_size(kind: Kind, value: &Value) -> usize {
    let mut count = Count(0);
    put_value(&mut count, kind, value);
    count.0
}

pub(super) fn text_size(kind: Kind, len: usize) -> usize {
    let fixed = if kind.is_editor() { EDITOR_FIXED } else { 0 };
    let mut count = Count(usize::from(kind.depth > 0) + fixed);
    put_varint(&mut count, len as u64);
    count.0.saturating_add(len)
}

fn put_config(out: &mut impl Out, config: &Config) {
    out.put(&[match config.channel {
        Channel::Production => 0,
        Channel::Development => 1,
    }]);
    put_varint(out, u64::from(config.schema));
    for text in [&config.app, &config.version, &config.owner] {
        put_text(out, text);
    }
}

fn put_page(out: &mut impl Out, page: &SavedPage) {
    put_text(out, &page.route);
    put_varint(out, page.instance);
    put_text(out, &page.params);
}

/// Pila de `NRS2`, que se omite vacía, o de `NRS3`, que siempre se escribe.
fn put_stack(out: &mut impl Out, stack: &[SavedPage], editors: bool) {
    if editors || !stack.is_empty() {
        put_varint(out, stack.len() as u64);
        stack.iter().for_each(|page| put_page(out, page));
    }
}

fn page_memory(route: &str, params: &str) -> usize {
    (ENTRY_COST + route.len()).saturating_add(params.len())
}

fn stack_memory(stack: &[SavedPage]) -> usize {
    (stack.iter()).fold(0, |sum, page| {
        sum.saturating_add(page_memory(&page.route, &page.params))
    })
}

/// Cuántas páginas de `stack`, desde la raíz, caben en `limits`.
///
/// Se decide antes que los valores: sin su página, un valor no sirve. Nunca se
/// salta una página, porque las de encima dependen de ella.
pub(super) fn fit_stack(config: &Config, limits: &Limits, stack: &[SavedPage]) -> usize {
    let mut fixed = Count(HEADER);
    put_config(&mut fixed, config);
    put_varint(&mut fixed, 0);
    let (mut pages, mut memory) = (Count(0), 0_usize);
    let mut seen = std::collections::HashSet::new();
    for (index, page) in stack.iter().enumerate() {
        put_page(&mut pages, page);
        memory = memory.saturating_add(page_memory(&page.route, &page.params));
        let mut section = Count(0);
        put_varint(&mut section, index as u64 + 1);
        section.0 = section.0.saturating_add(pages.0);
        let fits = index < limits.pages
            && (1..=MAX_ID).contains(&page.route.len())
            && page.params.len() <= limits.params
            && stack::valid_instance(page.instance)
            && seen.insert(page.instance)
            && section.0 <= limits.navigation
            && fixed.0.saturating_add(section.0) <= limits.total
            && memory <= limits.memory;
        if !fits {
            return index;
        }
    }
    stack.len()
}

/// Candidato a entrar en una captura, con su valor ya medido.
pub(super) struct Item<'a> {
    pub(super) path: &'a str,
    pub(super) id: &'a str,
    /// Bytes del valor serializado.
    pub(super) value: usize,
    /// Bytes de su texto en memoria.
    pub(super) text: usize,
    /// Espera destino desde una captura anterior.
    pub(super) carried: bool,
}

impl Item<'_> {
    fn weight(&self) -> usize {
        (self.path.len() + self.id.len()).saturating_add(self.value)
    }
}

/// Elige qué valores caben después de `stack`, que ya se eligió con
/// [`fit_stack`]. `items` está ordenado por (ruta, nombre).
///
/// Primero el estado vigente y después el que espera destino; dentro de cada
/// grupo, del más pequeño al más grande y, a igual tamaño, en orden de
/// identidad. Solo cuentan tamaños: el resultado no depende del orden de
/// registro ni del contenido.
pub(super) fn select(
    config: &Config,
    limits: &Limits,
    stack: &[SavedPage],
    items: &[Item<'_>],
) -> Result<Vec<bool>, SaveError> {
    let texts = [&config.app, &config.version, &config.owner];
    if config.app.is_empty() || texts.iter().any(|text| text.len() > MAX_ID) {
        return Err(SaveError::InvalidConfig);
    }
    let mut fixed = Count(HEADER);
    put_config(&mut fixed, config);
    put_stack(&mut fixed, stack, false);
    let stack_memory = stack_memory(stack);
    let fits = |keep: &[bool]| {
        let (mut previous, mut count, mut memory) = ("", 0_usize, stack_memory);
        let mut bytes = Count(fixed.0);
        let mut editors = false;
        for (item, _) in items.iter().zip(keep).filter(|(_, keep)| **keep) {
            editors |= item.id.starts_with(PREFIX)
                || item.id.starts_with(scroll::PREFIX)
                || item.id.starts_with(focus::PREFIX);
            put_shared(&mut bytes, previous, item.path);
            put_text(&mut bytes, item.id);
            bytes.0 = bytes.0.saturating_add(2 + item.value);
            let cost = ENTRY_COST + item.path.len() + item.id.len();
            memory = memory.saturating_add(cost.saturating_add(item.text));
            previous = item.path;
            count += 1;
        }
        put_varint(&mut bytes, count as u64);
        // `NRS3` a `NRS5` escriben la pila aunque esté vacía.
        if editors && stack.is_empty() {
            bytes.0 += 1;
        }
        bytes.0 <= limits.total && memory <= limits.memory && count <= limits.entries
    };
    let mut keep = vec![true; items.len()];
    if fits(&keep) {
        return Ok(keep);
    }
    keep.fill(false);
    if !fits(&keep) {
        return Err(SaveError::LimitTooSmall);
    }
    // Primero los valores de la app y los editores; después los scrolls y, al
    // final, el foco: nunca desplazan algo más importante.
    let group = |item: &Item<'_>| {
        if item.id.starts_with(focus::PREFIX) {
            2
        } else {
            u8::from(item.id.starts_with(scroll::PREFIX))
        }
    };
    for (rank, carried) in [
        (0, false),
        (0, true),
        (1, false),
        (1, true),
        (2, false),
        (2, true),
    ] {
        let mut order: Vec<usize> = (0..items.len())
            .filter(|&index| items[index].carried == carried && group(&items[index]) == rank)
            .collect();
        order.sort_by_key(|&index| items[index].weight());
        // Quitar una entrada nunca agranda el resto, así que «caben los `n`
        // primeros» es monótono y se puede buscar por mitades.
        let (mut low, mut high) = (0, order.len());
        while low < high {
            let middle = (low + high).div_ceil(2);
            let mut trial = keep.clone();
            order[..middle]
                .iter()
                .for_each(|&index| trial[index] = true);
            if fits(&trial) {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        order[..low].iter().for_each(|&index| keep[index] = true);
    }
    Ok(keep)
}

/// ¿Puede escribirse, sea cual sea el espacio libre?
pub(super) fn admissible(limits: &Limits, kind: Kind, text: usize) -> bool {
    text <= limits.text && kind.depth <= MAX_DEPTH
}

impl Snapshot {
    /// Serializa la captura: `NRS1` si solo tiene valores, `NRS2` si además
    /// tiene páginas, `NRS3` si guarda algún editor, `NRS4` si guarda algún
    /// scroll y `NRS5` si guarda el foco.
    ///
    /// El mismo estado produce los mismos bytes. Lo que no cabe en `limits`
    /// se omite entero y se cuenta en el resultado; primero se reparte el espacio
    /// de la pila. Se puede llamar desde otro hilo.
    ///
    /// # Errors
    /// Si los datos de [`Config`] no son válidos o no cabe ni la cabecera.
    pub fn encode(&self, limits: &Limits) -> Result<Encoded, SaveError> {
        let (stack, cut) = (self.stack).split_at(fit_stack(&self.config, limits, &self.stack));
        // Los valores de una página que no se guarda no tienen a dónde volver.
        let unreachable = stack::segments(cut);
        let reachable: Vec<&SavedEntry> = (self.entries.iter())
            .filter(|entry| !stack::is_in(&unreachable, &entry.path))
            .collect();
        let fitting: Vec<&SavedEntry> = (reachable.iter().copied())
            .filter(|entry| admissible(limits, entry.kind, entry.value.text_len()))
            .collect();
        let items: Vec<_> = (fitting.iter())
            .map(|entry| Item {
                path: &entry.path,
                id: &entry.id,
                value: value_size(entry.kind, &entry.value),
                text: entry.value.text_len(),
                carried: entry.carries > 0,
            })
            .collect();
        let keep = select(&self.config, limits, stack, &items)?;
        let entries = keep.iter().filter(|keep| **keep).count();

        let mut bytes = Vec::with_capacity(limits.total.min(4 << 10));
        bytes.put(MAGIC);
        let kept = || (fitting.iter().zip(&keep)).filter(|(_, keep)| **keep);
        let editors = kept().any(|(entry, _)| entry.kind.is_editor());
        let scrolls = kept().any(|(entry, _)| entry.kind.is_scroll());
        let focused = kept().any(|(entry, _)| entry.kind.is_focus());
        let version = match () {
            () if focused => WITH_FOCUS,
            () if scrolls => WITH_SCROLLS,
            () if editors => WITH_EDITORS,
            () if stack.is_empty() => VALUES_ONLY,
            () => WITH_STACK,
        };
        bytes.put(&[version]);
        bytes.put(&[0; HEADER - 4]);
        put_config(&mut bytes, &self.config);
        put_stack(&mut bytes, stack, editors || scrolls || focused);
        put_varint(&mut bytes, entries as u64);
        let mut previous = "";
        for (entry, _) in fitting.iter().zip(&keep).filter(|(_, keep)| **keep) {
            put_shared(&mut bytes, previous, &entry.path);
            put_text(&mut bytes, &entry.id);
            bytes.put(&[entry.kind.tag(), entry.carries]);
            put_value(&mut bytes, entry.kind, &entry.value);
            previous = &entry.path;
        }
        seal(&mut bytes);
        debug_assert!(bytes.len() <= limits.total);
        Ok(Encoded {
            bytes,
            pages: stack.len(),
            entries,
            oversized: reachable.len() - fitting.len(),
            omitted: fitting.len() - entries,
        })
    }

    /// Lee una captura de bytes que pueden estar dañados. Nada se aplica hasta
    /// entregarla a [`RestorationRegistry::load`](super::RestorationRegistry::load),
    /// que comprueba a quién pertenece.
    ///
    /// # Errors
    /// Si los bytes no son una captura válida o superan `limits`.
    pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Self, DecodeError> {
        decode(bytes, limits)
    }
}

/// Completa la longitud y el CRC de la cabecera.
pub(super) fn seal(bytes: &mut [u8]) {
    let body = (bytes.len() - HEADER) as u32;
    bytes[4..8].copy_from_slice(&body.to_le_bytes());
    let crc = checksum(bytes);
    bytes[8..HEADER].copy_from_slice(&crc.to_le_bytes());
}

/// CRC-32/ISO-HDLC de todo menos el propio CRC.
fn checksum(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut index = 0;
        while index < 256 {
            let mut crc = index as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0_u32.wrapping_sub(crc & 1));
                bit += 1;
            }
            table[index] = crc;
            index += 1;
        }
        table
    };
    let covered = bytes[..8].iter().chain(&bytes[HEADER..]);
    !covered.fold(!0, |crc, byte| {
        (crc >> 8) ^ TABLE[usize::from(crc as u8 ^ byte)]
    })
}

// --- Lectura ----------------------------------------------------------------

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.bytes.split_at_checked(len)?;
        self.bytes = rest;
        Some(taken)
    }

    fn byte(&mut self) -> Result<u8, DecodeError> {
        match self.take(1) {
            Some(byte) => Ok(byte[0]),
            None => Err(DecodeError::Truncated),
        }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let taken = self.take(N).ok_or(DecodeError::Truncated)?;
        taken.try_into().map_err(|_| DecodeError::Truncated)
    }

    /// LEB128 de hasta 64 bits. `invalid` si desborda o tiene bytes de sobra.
    fn varint(&mut self, invalid: DecodeError) -> Result<u64, DecodeError> {
        let mut value = 0_u64;
        for index in 0..10 {
            let byte = self.byte()?;
            if index == 9 && byte > 1 {
                break;
            }
            value |= u64::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                return if byte == 0 && index > 0 {
                    Err(invalid)
                } else {
                    Ok(value)
                };
            }
        }
        Err(invalid)
    }

    fn length(&mut self) -> Result<usize, DecodeError> {
        let value = self.varint(DecodeError::InvalidLength)?;
        usize::try_from(value).map_err(|_| DecodeError::InvalidLength)
    }

    /// Texto prestado de la entrada: no reserva memoria.
    fn text(&mut self, max: usize) -> Result<&'a str, DecodeError> {
        let len = self.length()?;
        if len > self.bytes.len() {
            return Err(DecodeError::InvalidLength);
        }
        if len > max {
            return Err(DecodeError::TooLarge);
        }
        let bytes = self.take(len).ok_or(DecodeError::InvalidLength)?;
        std::str::from_utf8(bytes).map_err(|_| DecodeError::InvalidEncoding)
    }

    /// Las dos partes de una ruta que comparte prefijo con `previous`.
    fn path<'p>(&mut self, previous: &'p str) -> Result<(&'p str, &'a str), DecodeError> {
        let shared = self.length()?;
        let (prefix, next) = previous
            .split_at_checked(shared)
            .ok_or(DecodeError::InvalidLength)?;
        let rest = self.text(MAX_PATH)?;
        // El prefijo es el más largo posible: solo hay una forma de escribirlo.
        if rest.chars().next().is_some_and(|ch| next.starts_with(ch)) {
            return Err(DecodeError::InvalidLength);
        }
        if prefix.len() + rest.len() > MAX_PATH {
            return Err(DecodeError::TooLarge);
        }
        Ok((prefix, rest))
    }

    fn data(&mut self, scalar: Scalar, max_text: usize) -> Result<RawData<'a>, DecodeError> {
        let invalid = DecodeError::InvalidValue;
        let unsigned = |value: u64, max: u64| {
            let valid = value <= max;
            valid.then_some(Data::Unsigned(value)).ok_or(invalid)
        };
        let signed = |value: u64, min: i64, max: i64| {
            let value = (value >> 1) as i64 ^ -((value & 1) as i64);
            let valid = (min..=max).contains(&value);
            valid.then_some(Data::Signed(value)).ok_or(invalid)
        };
        let data = match scalar {
            Scalar::Bool => match self.byte()? {
                0 => Data::Bool(false),
                1 => Data::Bool(true),
                _ => return Err(invalid),
            },
            Scalar::U8 => unsigned(self.varint(invalid)?, u8::MAX.into())?,
            Scalar::U16 => unsigned(self.varint(invalid)?, u16::MAX.into())?,
            Scalar::U32 => unsigned(self.varint(invalid)?, u32::MAX.into())?,
            // `usize` ocupa 64 bits en el formato: si no cabe en esta
            // arquitectura, se descarta solo ese valor al aplicarlo.
            Scalar::U64 | Scalar::Usize => Data::Unsigned(self.varint(invalid)?),
            Scalar::I8 => signed(self.varint(invalid)?, i8::MIN.into(), i8::MAX.into())?,
            Scalar::I16 => signed(self.varint(invalid)?, i16::MIN.into(), i16::MAX.into())?,
            Scalar::I32 => signed(self.varint(invalid)?, i32::MIN.into(), i32::MAX.into())?,
            Scalar::I64 | Scalar::Isize => signed(self.varint(invalid)?, i64::MIN, i64::MAX)?,
            Scalar::F32 => Data::Single(f32::from_bits(u32::from_le_bytes(self.array()?))),
            Scalar::F64 => Data::Double(f64::from_bits(u64::from_le_bytes(self.array()?))),
            Scalar::String => return self.text(max_text).map(RawData::Text),
            Scalar::Field | Scalar::Area => return self.editor(max_text),
            Scalar::Scroll => Data::Scroll(self.scroll()?),
            Scalar::Focus => Data::Focus(self.focus()?),
        };
        Ok(RawData::Plain(data))
    }

    fn coordinate(&mut self, min: f32) -> Result<f32, DecodeError> {
        let value = f32::from_bits(u32::from_le_bytes(self.array()?));
        // Rechaza también NaN e infinitos.
        if (min..=MAX_COORD).contains(&value) {
            Ok(value)
        } else {
            Err(DecodeError::InvalidValue)
        }
    }

    fn focus(&mut self) -> Result<FocusData, DecodeError> {
        let marks = self.byte()?;
        if marks & !FOCUS_KEYBOARD != 0 {
            return Err(DecodeError::InvalidValue);
        }
        Ok(FocusData {
            keyboard: marks & FOCUS_KEYBOARD != 0,
            process: u64::from_le_bytes(self.array()?),
        })
    }

    fn scroll(&mut self) -> Result<ScrollData, DecodeError> {
        let invalid = DecodeError::InvalidValue;
        let marks = self.byte()?;
        if marks & !(SCROLL_ANCHORED | SCROLL_HORIZONTAL) != 0 {
            return Err(invalid);
        }
        let mut pairs = [[0.0; 2]; 3];
        for pair in &mut pairs {
            for value in pair.iter_mut() {
                *value = self.coordinate(0.0)?;
            }
        }
        let [offset, viewport, max] = pairs;
        let count = usize::from(self.byte()?);
        let anchored = marks & SCROLL_ANCHORED != 0;
        if count > MAX_ANCHORS || (count > 0 && !anchored) {
            return Err(invalid);
        }
        let mut anchors = Vec::with_capacity(count);
        for _ in 0..count {
            let hash = u64::from_le_bytes(self.array()?);
            let delta = self.coordinate(-MAX_COORD)?;
            if anchors.iter().any(|(seen, _)| *seen == hash) {
                return Err(invalid);
            }
            anchors.push((hash, delta));
        }
        Ok(ScrollData {
            anchored,
            horizontal: marks & SCROLL_HORIZONTAL != 0,
            offset,
            viewport,
            max,
            anchors,
        })
    }

    fn editor(&mut self, max_text: usize) -> Result<RawData<'a>, DecodeError> {
        let invalid = DecodeError::InvalidValue;
        let marks = self.byte()?;
        if marks & !EDITOR_TEXT != 0 {
            return Err(invalid);
        }
        let base = u64::from_le_bytes(self.array()?);
        let base_len = self.varint(invalid)?;
        let (text, draft) = if marks & EDITOR_TEXT != 0 {
            let text = self.text(max_text)?;
            (Some(text), fingerprint(text))
        } else {
            (None, u64::from_le_bytes(self.array()?))
        };
        let (anchor, caret) = (self.varint(invalid)?, self.varint(invalid)?);
        let max = text.map_or(MAX_POSITION, |text| text.chars().count() as u64);
        if anchor > max || caret > max {
            return Err(invalid);
        }
        Ok(RawData::Editor {
            text,
            data: EditorData {
                base,
                base_len,
                draft,
                text: None,
                anchor,
                caret,
            },
        })
    }
}

/// Lee la pila y lo que ocupará en memoria. Solo `NRS3` la admite vacía.
fn read_stack(
    reader: &mut Reader<'_>,
    limits: &Limits,
    empty: bool,
) -> Result<(Vec<SavedPage>, usize), DecodeError> {
    let before = reader.bytes.len();
    let count = reader.length()?;
    if count == 0 && !empty {
        return Err(DecodeError::InvalidStack);
    }
    if count > limits.pages {
        return Err(DecodeError::TooManyPages);
    }
    let mut pages = Vec::with_capacity(count.min(reader.bytes.len() / MIN_PAGE));
    let mut seen = std::collections::HashSet::new();
    let mut memory = 0_usize;
    for _ in 0..count {
        let route = reader.text(MAX_ID)?;
        let instance = reader.varint(DecodeError::InvalidStack)?;
        let params = reader.text(limits.params)?;
        if route.is_empty() || !stack::valid_instance(instance) || !seen.insert(instance) {
            return Err(DecodeError::InvalidStack);
        }
        memory = memory.saturating_add(page_memory(route, params));
        if memory > limits.memory {
            return Err(DecodeError::TooLarge);
        }
        pages.push(SavedPage {
            route: route.into(),
            params: params.into(),
            instance,
        });
    }
    if before - reader.bytes.len() > limits.navigation {
        return Err(DecodeError::TooLarge);
    }
    Ok((pages, memory))
}

/// Dato leído cuyo texto sigue prestado, hasta saber que cabe en memoria.
enum RawData<'a> {
    Plain(Data),
    Text(&'a str),
    Editor {
        text: Option<&'a str>,
        data: EditorData,
    },
}

fn decode(bytes: &[u8], limits: &Limits) -> Result<Snapshot, DecodeError> {
    if bytes.len() > limits.total {
        return Err(DecodeError::TooLarge);
    }
    let magic = bytes.len().min(MAGIC.len());
    if bytes[..magic] != MAGIC[..magic] {
        return Err(DecodeError::InvalidHeader);
    }
    let mut reader = Reader { bytes };
    reader.array::<3>()?;
    let version = reader.byte()?;
    if ![
        VALUES_ONLY,
        WITH_STACK,
        WITH_EDITORS,
        WITH_SCROLLS,
        WITH_FOCUS,
    ]
    .contains(&version)
    {
        return Err(DecodeError::UnsupportedVersion);
    }
    let body = u32::from_le_bytes(reader.array()?) as usize;
    let crc = u32::from_le_bytes(reader.array()?);
    if reader.bytes.len() < body {
        return Err(DecodeError::Truncated);
    }
    if reader.bytes.len() > body {
        return Err(DecodeError::InvalidLength);
    }
    if checksum(bytes) != crc {
        return Err(DecodeError::InvalidIntegrity);
    }

    let channel = match reader.byte()? {
        0 => Channel::Production,
        1 => Channel::Development,
        _ => return Err(DecodeError::InvalidHeader),
    };
    let schema = u32::try_from(reader.varint(DecodeError::InvalidHeader)?)
        .map_err(|_| DecodeError::InvalidHeader)?;
    let app = reader.text(MAX_ID)?;
    if app.is_empty() {
        return Err(DecodeError::InvalidHeader);
    }
    let config = Config {
        app: app.into(),
        version: reader.text(MAX_ID)?.into(),
        owner: reader.text(MAX_ID)?.into(),
        channel,
        schema,
        limits: *limits,
        await_owner: false,
        editors: true,
        focus: super::FocusRestore::FocusAndKeyboard,
    };

    let (stack, mut memory) = match version {
        WITH_STACK => read_stack(&mut reader, limits, false)?,
        WITH_EDITORS | WITH_SCROLLS | WITH_FOCUS => read_stack(&mut reader, limits, true)?,
        _ => (Vec::new(), 0),
    };
    let (mut editors, mut scrolls, mut focused) = (false, false, false);
    let count = reader.length()?;
    if count > limits.entries {
        return Err(DecodeError::TooManyEntries);
    }
    let mut entries: Vec<SavedEntry> =
        Vec::with_capacity(count.min(reader.bytes.len() / MIN_ENTRY));
    for _ in 0..count {
        let (last_path, last_id) = entries
            .last()
            .map_or(("", ""), |last| (&last.path, &last.id));
        let path = reader.path(last_path)?;
        let id = reader.text(MAX_ID)?;
        // Las claves de la app se escriben con los caracteres de control
        // escapados: ninguna ruta los contiene.
        if path.1.chars().any(char::is_control) {
            return Err(DecodeError::InvalidEncoding);
        }
        let kind = Kind::from_tag(reader.byte()?).ok_or(DecodeError::InvalidType)?;
        // Los editores solo existen desde `NRS3` y los scrolls en `NRS4`; solo
        // ellos usan su prefijo.
        if (kind.is_editor() && version < WITH_EDITORS)
            || (kind.is_scroll() && version < WITH_SCROLLS)
            || (kind.is_focus() && version < WITH_FOCUS)
        {
            return Err(DecodeError::InvalidType);
        }
        if kind.is_editor() != id.starts_with(PREFIX)
            || kind.is_scroll() != id.starts_with(scroll::PREFIX)
            || kind.is_focus() != id.starts_with(focus::PREFIX)
            // Un solo editor tiene el foco.
            || (kind.is_focus() && focused)
        {
            return Err(DecodeError::InvalidValue);
        }
        editors |= kind.is_editor();
        scrolls |= kind.is_scroll();
        focused |= kind.is_focus();
        let carries = reader.byte()?;
        if carries > MAX_CARRIES {
            return Err(DecodeError::InvalidAge);
        }
        let some = if kind.depth > 0 { reader.byte()? } else { 0 };
        if some > kind.depth {
            return Err(DecodeError::InvalidValue);
        }
        let data = if some < kind.depth {
            RawData::Plain(Data::Nothing)
        } else {
            reader.data(kind.scalar, limits.text)?
        };
        let text = match &data {
            RawData::Text(text) => text.len(),
            RawData::Editor { text, .. } => text.map_or(0, str::len),
            RawData::Plain(_) => 0,
        };
        // Un prefijo compartido ocupa dos bytes y puede crecer a miles: se
        // cuenta antes de copiar nada.
        memory += ENTRY_COST + path.0.len() + path.1.len() + id.len() + text;
        if memory > limits.memory {
            return Err(DecodeError::TooLarge);
        }
        let path = [path.0, path.1].concat();
        match (last_path, last_id).cmp(&(&path, id)) {
            std::cmp::Ordering::Equal if !entries.is_empty() => {
                return Err(DecodeError::DuplicateKey);
            }
            std::cmp::Ordering::Greater => return Err(DecodeError::InvalidOrder),
            _ => {}
        }
        let data = match data {
            RawData::Plain(data) => data,
            RawData::Text(text) => Data::Text(text.into()),
            RawData::Editor { text, mut data } => {
                data.text = text.map(Into::into);
                Data::Editor(data)
            }
        };
        entries.push(SavedEntry {
            path: path.into(),
            id: id.into(),
            kind,
            value: Value { some, data },
            carries,
        });
    }
    if !reader.bytes.is_empty() {
        return Err(DecodeError::InvalidLength);
    }
    // Una sola representación: `NRS3` sin editores, `NRS4` sin scrolls y `NRS5`
    // sin foco debían escribirse como antes.
    if (version == WITH_EDITORS && !editors)
        || (version == WITH_SCROLLS && !scrolls)
        || (version == WITH_FOCUS && !focused)
    {
        return Err(DecodeError::InvalidHeader);
    }
    Ok(Snapshot {
        config,
        stack,
        entries,
    })
}
