//! Valores admitidos y su relación con una señal viva.

use engine::state::{Signal, WeakSignal};
use engine::tree::WidgetTree;

pub(super) use sealed::Codec;

/// Tipos que [`value`](super::value) acepta: `bool`, enteros de hasta 64 bits,
/// `f32`, `f64`, `String` y `Option` de cualquiera de ellos.
///
/// Está sellado: cada tipo tiene una etiqueta fija en el formato serializado.
pub trait RestoreValue: Codec + Clone + PartialEq + Send + Sync + 'static {}

impl<T: Codec + Clone + PartialEq + Send + Sync + 'static> RestoreValue for T {}

pub(super) use sealed::{Data, EditorData, FocusData, Kind, Scalar, ScrollData, Value};

/// `Option` anidados que admite el formato serializado.
pub(super) const MAX_DEPTH: u8 = 7;

mod sealed {
    /// Tipo base. El número es su etiqueta en el formato `NRS1`: no cambia ni se
    /// reutiliza.
    #[derive(Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum Scalar {
        Bool = 1,
        U8 = 2,
        U16 = 3,
        U32 = 4,
        U64 = 5,
        Usize = 6,
        I8 = 7,
        I16 = 8,
        I32 = 9,
        I64 = 10,
        Isize = 11,
        F32 = 12,
        F64 = 13,
        String = 14,
        /// Estado de un `TextField` (formato `NRS3`).
        Field = 15,
        /// Estado de un `TextArea` (formato `NRS3`).
        Area = 16,
        /// Posición de un contenedor con scroll (formato `NRS4`).
        Scroll = 17,
        /// Editor que tenía el foco (formato `NRS5`).
        Focus = 18,
    }

    /// Tipo exacto de la señal. Un cambio de tipo descarta el valor guardado.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct Kind {
        pub scalar: Scalar,
        /// Cuántos `Option` lo envuelven.
        pub depth: u8,
    }

    impl Kind {
        /// ¿Es el estado de un editor?
        pub fn is_editor(self) -> bool {
            matches!(self.scalar, Scalar::Field | Scalar::Area)
        }

        /// ¿Es la posición de un scroll?
        pub fn is_scroll(self) -> bool {
            self.scalar == Scalar::Scroll
        }

        /// ¿Es el foco de un editor?
        pub fn is_focus(self) -> bool {
            self.scalar == Scalar::Focus
        }

        /// Etiqueta del formato. `depth` no supera [`super::MAX_DEPTH`].
        pub fn tag(self) -> u8 {
            (self.depth << 5) | self.scalar as u8
        }

        pub fn from_tag(tag: u8) -> Option<Self> {
            let scalar = match tag & 0x1f {
                1 => Scalar::Bool,
                2 => Scalar::U8,
                3 => Scalar::U16,
                4 => Scalar::U32,
                5 => Scalar::U64,
                6 => Scalar::Usize,
                7 => Scalar::I8,
                8 => Scalar::I16,
                9 => Scalar::I32,
                10 => Scalar::I64,
                11 => Scalar::Isize,
                12 => Scalar::F32,
                13 => Scalar::F64,
                14 => Scalar::String,
                // Un editor nunca va dentro de un `Option`.
                15 if tag >> 5 == 0 => Scalar::Field,
                16 if tag >> 5 == 0 => Scalar::Area,
                // Ni un scroll.
                17 if tag >> 5 == 0 => Scalar::Scroll,
                // Ni el foco.
                18 if tag >> 5 == 0 => Scalar::Focus,
                _ => return None,
            };
            Some(Self {
                scalar,
                depth: tag >> 5,
            })
        }
    }

    /// Dato sin referencias a la app.
    #[derive(Clone)]
    pub struct Value {
        /// Cuántos `Some` envuelven a `data`.
        pub some: u8,
        pub data: Data,
    }

    #[derive(Clone)]
    pub enum Data {
        /// El `None` que hay dentro de esos `Some`.
        Nothing,
        Bool(bool),
        Unsigned(u64),
        Signed(i64),
        Single(f32),
        Double(f64),
        Text(Box<str>),
        Editor(EditorData),
        Scroll(ScrollData),
        Focus(FocusData),
    }

    /// Editor enfocado al guardar (`focus.rs`). No guarda texto ni posiciones.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct FocusData {
        /// El teclado virtual estaba visible y pedido por ese editor.
        pub keyboard: bool,
        /// Marca aleatoria del proceso que guardó: distingue una recreación
        /// de la Activity (mismo proceso) de la muerte del proceso.
        pub process: u64,
    }

    /// Estado de un editor. Las posiciones son índices de `char` del texto que
    /// describen: el borrador si viaja, o el que tenga la huella `draft`.
    #[derive(Clone, PartialEq, Eq)]
    pub struct EditorData {
        /// Huella y bytes del valor del modelo sobre el que se escribió.
        pub base: u64,
        pub base_len: u64,
        /// Huella del texto que tenía el editor.
        pub draft: u64,
        /// Ese texto, solo si difiere de la base y ninguna señal registrada lo
        /// lleva ya.
        pub text: Option<Box<str>>,
        pub anchor: u64,
        pub caret: u64,
    }

    /// Posición de un contenedor con scroll, en px lógicos (`scroll.rs`).
    #[derive(Clone, PartialEq)]
    pub struct ScrollData {
        /// Guarda anclas: modalidad por elemento de referencia.
        pub anchored: bool,
        /// Las anclas miden el eje horizontal.
        pub horizontal: bool,
        pub offset: [f32; 2],
        /// Viewport al guardar: distingue un cambio de tamaño de unos datos
        /// que aún no llegaron.
        pub viewport: [f32; 2],
        /// Desplazamiento máximo al guardar.
        pub max: [f32; 2],
        /// Huella de la identidad de cada fila y distancia de su borde al del
        /// viewport, desde la primera visible.
        pub anchors: Vec<(u64, f32)>,
    }

    impl Value {
        pub fn text_len(&self) -> usize {
            match &self.data {
                Data::Text(text) => text.len(),
                Data::Editor(editor) => editor.text.as_ref().map_or(0, |text| text.len()),
                _ => 0,
            }
        }
    }

    pub trait Codec: Sized {
        const KIND: Kind;
        fn to_value(&self) -> Value;
        fn from_value(some: u8, data: &Data) -> Option<Self>;
        /// Bytes de texto que copiaría `to_value`.
        fn text_len(&self) -> usize {
            0
        }
    }
}

macro_rules! scalar {
    ($($ty:ty: $scalar:ident, $data:ident, $to:expr, $from:expr;)*) => {$(
        impl Codec for $ty {
            const KIND: Kind = Kind { scalar: Scalar::$scalar, depth: 0 };
            fn to_value(&self) -> Value {
                let to: fn(&$ty) -> _ = $to;
                Value { some: 0, data: Data::$data(to(self)) }
            }
            fn from_value(some: u8, data: &Data) -> Option<Self> {
                match data {
                    Data::$data(data) if some == 0 => $from(data),
                    _ => None,
                }
            }
        }
    )*};
}

scalar! {
    bool: Bool, Bool, |value| *value, |data: &bool| Some(*data);
    u8: U8, Unsigned, |value| (*value).into(), |data: &u64| (*data).try_into().ok();
    u16: U16, Unsigned, |value| (*value).into(), |data: &u64| (*data).try_into().ok();
    u32: U32, Unsigned, |value| (*value).into(), |data: &u64| (*data).try_into().ok();
    u64: U64, Unsigned, |value| *value, |data: &u64| Some(*data);
    usize: Usize, Unsigned, |value| *value as u64, |data: &u64| (*data).try_into().ok();
    i8: I8, Signed, |value| (*value).into(), |data: &i64| (*data).try_into().ok();
    i16: I16, Signed, |value| (*value).into(), |data: &i64| (*data).try_into().ok();
    i32: I32, Signed, |value| (*value).into(), |data: &i64| (*data).try_into().ok();
    i64: I64, Signed, |value| *value, |data: &i64| Some(*data);
    isize: Isize, Signed, |value| *value as i64, |data: &i64| (*data).try_into().ok();
    f32: F32, Single, |value| *value, |data: &f32| Some(*data);
    f64: F64, Double, |value| *value, |data: &f64| Some(*data);
}

impl Codec for String {
    const KIND: Kind = Kind {
        scalar: Scalar::String,
        depth: 0,
    };
    fn to_value(&self) -> Value {
        Value {
            some: 0,
            data: Data::Text(self.as_str().into()),
        }
    }
    fn from_value(some: u8, data: &Data) -> Option<Self> {
        match data {
            Data::Text(text) if some == 0 => Some(text.to_string()),
            _ => None,
        }
    }
    fn text_len(&self) -> usize {
        self.len()
    }
}

impl<T: Codec> Codec for Option<T> {
    const KIND: Kind = Kind {
        scalar: T::KIND.scalar,
        depth: T::KIND.depth + 1,
    };
    fn to_value(&self) -> Value {
        match self {
            Some(value) => {
                let value = value.to_value();
                Value {
                    some: value.some + 1,
                    ..value
                }
            }
            None => Value {
                some: 0,
                data: Data::Nothing,
            },
        }
    }
    fn from_value(some: u8, data: &Data) -> Option<Self> {
        match (some, data) {
            (0, Data::Nothing) => Some(None),
            (0, _) => None,
            _ => T::from_value(some - 1, data).map(Some),
        }
    }
    fn text_len(&self) -> usize {
        self.as_ref().map_or(0, T::text_len)
    }
}

pub(super) enum Read {
    Dead,
    Sensitive,
    Value {
        value: Value,
        /// Nadie la modificó desde que se registró.
        untouched: bool,
    },
    /// Su texto supera lo pedido y no se copió.
    Large {
        len: usize,
        untouched: bool,
    },
}

impl Read {
    /// Un editor que guarda el texto de su borrador.
    pub(super) fn carries_text(&self) -> bool {
        matches!(
            self,
            Read::Value {
                value: Value {
                    data: Data::Editor(EditorData { text: Some(_), .. }),
                    ..
                },
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Applied {
    Restored,
    Superseded,
    Sensitive,
    Incompatible,
    Dead,
    /// Un borrador no se aplicó porque el modelo cambió.
    Conflict,
    /// Solo cursor y selección, descartados porque el texto ya es otro.
    Stale,
}

/// Señal registrada, sin su tipo. No la mantiene viva.
pub(super) trait Slot {
    fn kind(&self) -> Kind;
    /// Distingue señales vivas; no es una identidad entre generaciones.
    fn address(&self) -> usize;
    fn is_alive(&self) -> bool;
    fn is_sensitive(&self) -> bool;
    /// Copia el valor si su texto no pasa de `max_text` bytes.
    fn read(&self, max_text: usize) -> Read;
    /// Como [`Self::read`]; `elsewhere` indica que otra entrada de la captura ya
    /// lleva el texto de su señal.
    fn read_with(&self, max_text: usize, elsewhere: bool) -> Read {
        let _ = elsewhere;
        self.read(max_text)
    }
    fn apply(&self, value: &Value, tree: &mut WidgetTree) -> Applied;
    /// Widget de un editor y si admite que se le devuelva el foco.
    fn focus_target(&self) -> Option<(engine::tree::WidgetId, bool)> {
        None
    }
    /// Señal que muestra, si es un editor enlazado.
    fn linked(&self) -> Option<usize> {
        None
    }
    /// La señal enlazada recibió un valor restaurado: el editor lo muestra sin
    /// tratarlo como una edición.
    fn follow_model(&self, tree: &mut WidgetTree) {
        let _ = tree;
    }
}

pub(super) struct SignalSlot<T: RestoreValue> {
    signal: WeakSignal<T>,
    /// Versión al registrarse. Otra posterior es una edición más reciente.
    version: u64,
    /// La referencia débil conserva la reserva de memoria: ninguna otra señal
    /// puede ocupar esta dirección mientras exista el registro.
    address: usize,
}

impl<T: RestoreValue> SignalSlot<T> {
    pub(super) fn new(signal: &Signal<T>) -> Self {
        Self {
            signal: signal.downgrade(),
            version: signal.version(),
            address: signal.state_address(),
        }
    }
}

impl<T: RestoreValue> Slot for SignalSlot<T> {
    fn kind(&self) -> Kind {
        T::KIND
    }

    fn address(&self) -> usize {
        self.address
    }

    fn is_alive(&self) -> bool {
        self.signal.upgrade().is_some()
    }

    fn is_sensitive(&self) -> bool {
        self.signal
            .upgrade()
            .is_some_and(|signal| signal.is_sensitive())
    }

    fn read(&self, max_text: usize) -> Read {
        let Some(signal) = self.signal.upgrade() else {
            return Read::Dead;
        };
        if signal.is_sensitive() {
            return Read::Sensitive;
        }
        // Se mide y se copia el mismo valor: otro hilo puede cambiarlo.
        let value = signal.with(|value| match value.text_len() {
            len if len > max_text => Err(len),
            _len => {
                #[cfg(test)]
                super::tests::COPIED.with(|copied| copied.set(copied.get() + _len));
                Ok(value.to_value())
            }
        });
        // Otro hilo pudo marcarla mientras se copiaba.
        if signal.is_sensitive() {
            return Read::Sensitive;
        }
        let untouched = signal.version() == self.version;
        match value {
            Ok(value) => Read::Value { value, untouched },
            Err(len) => Read::Large { len, untouched },
        }
    }

    fn apply(&self, value: &Value, _tree: &mut WidgetTree) -> Applied {
        let Some(signal) = self.signal.upgrade() else {
            return Applied::Dead;
        };
        if signal.is_sensitive() {
            return Applied::Sensitive;
        }
        #[cfg(debug_assertions)]
        if crate::hot_state::restored(self.address) {
            return Applied::Superseded;
        }
        let Some(restored) = T::from_value(value.some, &value.data) else {
            return Applied::Incompatible;
        };
        // `update` serializa con las demás escrituras: nadie puede editar ni
        // dejar un valor a medias entre la comprobación y el cambio.
        // Devuelve `None` si el valor quedó igual, así que el resultado sale
        // por una variable.
        let mut applied = Applied::Superseded;
        signal.update(|current| {
            if signal.is_sensitive() {
                applied = Applied::Sensitive;
            } else if signal.version() == self.version {
                *current = restored;
                applied = Applied::Restored;
            }
        });
        applied
    }
}
