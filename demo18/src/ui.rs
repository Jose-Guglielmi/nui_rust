//! UI de **demo18**: pantalla "Settings" estilo app fintech iOS sobre el motor
//! retained-mode propio ([`engine::tree::WidgetTree`] + `taffy` re-exportado
//! por el engine). No es Dioxus: la composición usa las funciones de
//! `ui::compose` y los handlers mutan el árbol directamente.
//!
//! # Jerarquía visual
//!
//! ```text
//! root (columna, bg BG, pad de safe-area en runtime)
//! ├── header (fila, alto 48, pad_x 16)
//! │   ├── placeholder 36×36
//! │   ├── título "Settings" (17/700, centrado)
//! │   └── botón back 36×36 (círculo blanco) con chevron canvas 9×16
//! ├── scroll (columna, grow 1, SCROLLABLE, pad_x 16, pad_bottom 24)
//! │   ├── "General" (13/600 gris)
//! │   ├── tarjeta 1: Notifications / Appearance / Language
//! │   ├── "Security" (15/700)
//! │   ├── tarjeta 2: Face ID (toggle) / Linked Devices / Passcode /
//! │   │              Transaction Confirmation / Biometrics
//! │   ├── "Payments & Transfers" (15/700)
//! │   └── tarjeta 3: Faster Payments System / Scheduled Payments
//! └── tab bar (columna, fija)
//!     ├── hairline 1 px
//!     └── fila 56 px: Home / History / Pay / Search
//! ```
//!
//! # Interacción
//!
//! * **Toggle Face ID**: click en el track invierte `face_on`, repinta el
//!   track (`GREEN` ↔ `TOGGLE_OFF`) y recoloca el knob por `set_style`.
//! * **Tabs**: `active_tab` decide el color de Home/History/Search (negro
//!   activo, gris inactivo). Pay SIEMPRE es verde y va dentro de una pill
//!   `GREEN_SOFT`. Al cambiar de tab se regeneran los buffers de icono con
//!   `CanvasStore::set_lines` y se repintan los labels.
//! * **Hover (desktop)**: filas, botón back y tabs aplican `PRESSED` al
//!   entrar y restauran su paint base al salir.
//! * **Safe area**: un [`FrameHandler`] aplica `padding = base + inset` a la
//!   raíz cuando cambian los insets (Android edge-to-edge). El paint de la
//!   raíz NO se toca: el fondo sigue siendo full-bleed.
//!
//! # Iconos
//!
//! Todos los iconos son canvas de LÍNEAS (`CanvasLine`), sin curvas nativas.
//! [`icon_buffer`] devuelve un [`CanvasBuffer`] cuadrado para cada
//! [`IconKind`]; los chevrones decorativos usan buffers rectangulares
//! (`chevron_*_buffer`) para respetar el aspecto 8×14 / 9×16 del diseño.

use std::cell::{Cell, RefCell};
use std::f32::consts::TAU;
use std::rc::Rc;

use engine::taffy::ExpandedLengthPercentage;
use engine::taffy::prelude::{
    AlignItems, FlexDirection, LengthPercentage, Rect, Size, Style, auto, length, zero,
};
use engine::tree::{Paint, WidgetId, WidgetTree};
use engine::{CanvasBuffer, CanvasHandle, CanvasLine, EngineConfig, FrameHandler, StyleHelpers};

use ui::compose::{ContainerProps, mount_container, mount_text};
use ui::scope::Scope;

// ---------------------------------------------------------------------------
// Paleta del tema claro iOS
// ---------------------------------------------------------------------------

/// Colores del diseño, en hex sRGB del proyecto.
mod palette {
    use engine::color::srgb_rgba_from_hex;

    /// Fondo de la app.
    pub const BG: u32 = 0xF2_F2F7;
    /// Fondo de las tarjetas.
    pub const CARD: u32 = 0xFF_FF_FF;
    /// Texto principal.
    pub const TEXT: u32 = 0x11_11_14;
    /// Etiqueta de sección gris ("General").
    pub const LABEL_GRAY: u32 = 0x8A_8A_8E;
    /// Etiqueta de sección oscura ("Security", …).
    pub const LABEL_DARK: u32 = 0x0A_0A_0A;
    /// Fondo del chip cuadrado de cada fila.
    pub const CHIP: u32 = 0xF2_F3_F5;
    /// Separador entre filas de una tarjeta.
    pub const SEP: u32 = 0xEF_EF_F4;
    /// Chevron gris de las filas.
    pub const CHEVRON: u32 = 0xC7_C7_CC;
    /// Verde de acento (toggle ON, tab Pay).
    pub const GREEN: u32 = 0x34_C7_59;
    /// Fondo de la pill verde del tab Pay.
    pub const GREEN_SOFT: u32 = 0xE8_F9_EE;
    /// Toggle apagado.
    pub const TOGGLE_OFF: u32 = 0xE9_E9_EA;
    /// Feedback de hover/pressed.
    pub const PRESSED: u32 = 0xE9_E9_EE;
    /// Hairline superior de la tab bar.
    pub const HAIRLINE: u32 = 0xE5_E5_EA;
    /// Tab inactivo.
    pub const TAB_GRAY: u32 = 0x8A_8A_8E;

    /// RGBA sRGB opaco a partir de un hex del proyecto.
    #[must_use]
    pub fn rgb(hex: u32) -> [f32; 4] {
        srgb_rgba_from_hex(hex, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Constantes de diseño
// ---------------------------------------------------------------------------

/// Título de la ventana.
const TITLE: &str = "Settings";
/// Tamaño de fuente del título del header, px lógicos.
const HEADER_TITLE_FONT: f32 = 17.0;
/// Alto del header, px lógicos.
const HEADER_HEIGHT: f32 = 48.0;
/// Padding horizontal del header, px lógicos.
const HEADER_PAD_X: f32 = 16.0;
/// Lado del placeholder y del botón back, px lógicos.
const HEADER_BUTTON: f32 = 36.0;
/// Radio del botón back (círculo), px lógicos.
const BACK_RADIUS: f32 = 18.0;
/// Ancho/alto del chevron del botón back, px lógicos.
const BACK_CHEVRON_W: f32 = 9.0;
/// Alto del chevron del botón back, px lógicos.
const BACK_CHEVRON_H: f32 = 16.0;
/// Padding del área scrolleable, px lógicos.
const SCROLL_PAD_X: f32 = 16.0;
/// Padding inferior del área scrolleable, px lógicos.
const SCROLL_PAD_BOTTOM: f32 = 24.0;
/// Radio de las tarjetas, px lógicos.
const CARD_RADIUS: f32 = 16.0;
/// Alto de cada fila de tarjeta, px lógicos.
const ROW_HEIGHT: f32 = 60.0;
/// Padding horizontal de cada fila, px lógicos.
const ROW_PAD_X: f32 = 16.0;
/// Gap entre chip, texto y trailing, px lógicos.
const ROW_GAP: f32 = 12.0;
/// Lado del chip cuadrado, px lógicos.
const CHIP_SIZE: f32 = 36.0;
/// Radio del chip, px lógicos.
const CHIP_RADIUS: f32 = 10.0;
/// Lado del icono dentro del chip, px lógicos.
const ICON_SIZE: f32 = 18.0;
/// Ancho/alto del chevron de fila, px lógicos.
const ROW_CHEVRON_W: f32 = 8.0;
/// Alto del chevron de fila, px lógicos.
const ROW_CHEVRON_H: f32 = 14.0;
/// Alto del separador entre filas, px lógicos.
const SEPARATOR_HEIGHT: f32 = 1.0;
/// Sangría izquierda del separador (alinea con el texto), px lógicos.
const SEPARATOR_INSET: f32 = 64.0;
/// Ancho del track del toggle, px lógicos.
const TOGGLE_W: f32 = 51.0;
/// Alto del track del toggle, px lógicos.
const TOGGLE_H: f32 = 31.0;
/// Radio del track del toggle, px lógicos.
const TOGGLE_RADIUS: f32 = 15.5;
/// Lado del knob, px lógicos.
const KNOB_SIZE: f32 = 27.0;
/// Radio del knob, px lógicos.
const KNOB_RADIUS: f32 = 13.5;
/// Margen izquierdo del knob encendido, px lógicos.
const KNOB_ON_X: f32 = 22.0;
/// Margen izquierdo del knob apagado, px lógicos.
const KNOB_OFF_X: f32 = 2.0;
/// Margen superior del knob, px lógicos.
const KNOB_TOP: f32 = 2.0;
/// Alto de la barra de tabs, px lógicos.
const TAB_BAR_HEIGHT: f32 = 56.0;
/// Alto del hairline de la tab bar, px lógicos.
const TAB_HAIRLINE: f32 = 1.0;
/// Lado del icono de un tab, px lógicos.
const TAB_ICON_SIZE: f32 = 22.0;
/// Tamaño de fuente del label de un tab, px lógicos.
const TAB_FONT: f32 = 11.0;
/// Gap icono↔label dentro de un tab, px lógicos.
const TAB_GAP: f32 = 3.0;
/// Padding horizontal de la pill del tab Pay, px lógicos.
const TAB_PILL_PAD_X: f32 = 12.0;
/// Padding vertical de la pill del tab Pay, px lógicos.
const TAB_PILL_PAD_Y: f32 = 4.0;
/// Radio de la pill del tab Pay, px lógicos.
const TAB_PILL_RADIUS: f32 = 16.0;
/// Radio del feedback de hover de un tab, px lógicos.
const TAB_HOVER_RADIUS: f32 = 12.0;
/// Tamaño de fuente de las filas, px lógicos.
const ROW_FONT: f32 = 16.0;
/// Peso de fuente de las filas.
const ROW_WEIGHT: f32 = 500.0;
/// Tamaño de fuente de la cabecera de sección gris, px lógicos.
const SMALL_SECTION_FONT: f32 = 13.0;
/// Peso de la cabecera de sección gris.
const SMALL_SECTION_WEIGHT: f32 = 600.0;
/// Tamaño de fuente de las cabeceras de sección oscuras, px lógicos.
const SECTION_FONT: f32 = 15.0;
/// Peso de las cabeceras de sección oscuras.
const SECTION_WEIGHT: f32 = 700.0;
/// Grosor de los trazos de icono, px lógicos.
const ICON_STROKE: f32 = 1.7;
/// Tolerancia de comparación de safe area (px por lado).
const SAFE_AREA_EPSILON: f32 = 0.5;

// ---------------------------------------------------------------------------
// Tipos de dominio
// ---------------------------------------------------------------------------

/// Iconos disponibles para chips y tabs. Cada variante sabe dibujarse como
/// un buffer de líneas cuadrado (ver [`icon_buffer`]).
#[allow(dead_code)] // ChevronLeft/Right solo se construyen en tests; la UI usa buffers rectangulares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconKind {
    /// Chevron apuntando a la izquierda.
    ChevronLeft,
    /// Chevron apuntando a la derecha.
    ChevronRight,
    /// Campana (notificaciones).
    Bell,
    /// Sol (apariencia).
    Sun,
    /// Globo terráqueo (idioma).
    Globe,
    /// Cara sonriente (Face ID).
    Smiley,
    /// Smartphone (dispositivos vinculados).
    Smartphone,
    /// Llave (passcode).
    Key,
    /// Círculo con check (confirmación).
    CheckCircle,
    /// Huella dactilar (biometría).
    Fingerprint,
    /// Flecha hacia arriba (pagos).
    ArrowUp,
    /// Casa (tab Home).
    House,
    /// Reloj (tab History).
    Clock,
    /// Flechas de transferencia (tab Pay).
    Transfer,
    /// Lupa (tab Search).
    Magnifier,
}

/// Tabs de la barra inferior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    /// Inicio.
    Home,
    /// Historial.
    History,
    /// Pagos (siempre verde).
    Pay,
    /// Búsqueda.
    Search,
}

/// Orden visual de los tabs (y de los índices de los canvas/labels).
const TABS: [Tab; 4] = [Tab::Home, Tab::History, Tab::Pay, Tab::Search];

impl Tab {
    /// Texto del label del tab.
    fn label(self) -> &'static str {
        match self {
            Tab::Home => "Home",
            Tab::History => "History",
            Tab::Pay => "Pay",
            Tab::Search => "Search",
        }
    }

    /// Icono del tab.
    fn icon(self) -> IconKind {
        match self {
            Tab::Home => IconKind::House,
            Tab::History => IconKind::Clock,
            Tab::Pay => IconKind::Transfer,
            Tab::Search => IconKind::Magnifier,
        }
    }
}

/// Qué control cierra una fila de tarjeta por la derecha.
#[allow(dead_code)] // `None` no se usa hoy, pero forma parte del contrato del helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trailing {
    /// Chevron gris (fila navegable).
    Chevron,
    /// Toggle Face ID (fila con interruptor).
    Toggle,
    /// Nada (fila sin control).
    None,
}

/// Especificación estática de una fila.
#[derive(Debug, Clone, Copy)]
struct RowSpec {
    /// Icono del chip.
    icon: IconKind,
    /// Texto de la fila.
    label: &'static str,
    /// Control de la derecha.
    trailing: Trailing,
}

/// Filas de la tarjeta "General".
const GENERAL_ROWS: [RowSpec; 3] = [
    RowSpec {
        icon: IconKind::Bell,
        label: "Notifications",
        trailing: Trailing::Chevron,
    },
    RowSpec {
        icon: IconKind::Sun,
        label: "Appearance",
        trailing: Trailing::Chevron,
    },
    RowSpec {
        icon: IconKind::Globe,
        label: "Language",
        trailing: Trailing::Chevron,
    },
];

/// Filas de la tarjeta "Security".
const SECURITY_ROWS: [RowSpec; 5] = [
    RowSpec {
        icon: IconKind::Smiley,
        label: "Face ID",
        trailing: Trailing::Toggle,
    },
    RowSpec {
        icon: IconKind::Smartphone,
        label: "Linked Devices",
        trailing: Trailing::Chevron,
    },
    RowSpec {
        icon: IconKind::Key,
        label: "Passcode",
        trailing: Trailing::Chevron,
    },
    RowSpec {
        icon: IconKind::CheckCircle,
        label: "Transaction Confirmation",
        trailing: Trailing::Chevron,
    },
    RowSpec {
        icon: IconKind::Fingerprint,
        label: "Biometrics",
        trailing: Trailing::Chevron,
    },
];

/// Filas de la tarjeta "Payments & Transfers".
const PAYMENT_ROWS: [RowSpec; 2] = [
    RowSpec {
        icon: IconKind::ArrowUp,
        label: "Faster Payments System",
        trailing: Trailing::Chevron,
    },
    RowSpec {
        icon: IconKind::ArrowUp,
        label: "Scheduled Payments",
        trailing: Trailing::Chevron,
    },
];

/// Estado vivo de la pantalla. Clonable barato (`Rc`): los handlers capturan
/// una copia y mutan celdas compartidas.
#[derive(Clone)]
struct UiState {
    /// ¿El toggle Face ID está encendido?
    face_on: Rc<Cell<bool>>,
    /// Tab activo.
    active_tab: Rc<Cell<Tab>>,
    /// Track del toggle montado (slot para tests y futuros handlers).
    toggle_track: Rc<RefCell<Option<WidgetId>>>,
    /// Knob del toggle montado.
    toggle_knob: Rc<RefCell<Option<WidgetId>>>,
}

impl UiState {
    /// Estado inicial: Face ID encendido y Home activo.
    fn new() -> Self {
        Self {
            face_on: Rc::new(Cell::new(true)),
            active_tab: Rc::new(Cell::new(Tab::Home)),
            toggle_track: Rc::new(RefCell::new(None)),
            toggle_knob: Rc::new(RefCell::new(None)),
        }
    }
}

/// Handle de un tab: zona clicable, label y canvas de icono (para recolorear).
#[derive(Debug, Clone, Copy)]
struct TabParts {
    /// Contenedor exterior (zona de click y hover).
    id: WidgetId,
    /// Nodo de texto del label.
    label: WidgetId,
    /// Canvas del icono.
    canvas: CanvasHandle,
}

/// Ids que [`build`] devuelve a los tests (`#[allow(dead_code)]`: en
/// producción el engine descarta los handles).
#[allow(dead_code)]
struct Handles {
    /// Raíz del árbol.
    root: WidgetId,
    /// Contenedor scrolleable.
    scroll: WidgetId,
    /// Los cuatro tabs en el orden de [`TABS`].
    tabs: [TabParts; 4],
    /// Estado vivo compartido con los handlers.
    state: UiState,
}

// ---------------------------------------------------------------------------
// Helpers de estilos
// ---------------------------------------------------------------------------

/// Estilo de una hoja de texto: mide lo que su texto, sin shrink.
fn label_style() -> Style {
    Style {
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Estilo de la raíz: columna que llena la viewport. El padding base es cero;
/// la safe area lo amplía en runtime.
fn root_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        ..Style::default()
    }
}

/// Estilo del header: fila de alto fijo, centrada verticalmente.
fn header_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::CENTER,
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(HEADER_HEIGHT),
        },
        ..Style::default()
    }
    .pad_x(HEADER_PAD_X)
}

/// Placeholder invisible que equilibra el botón back y centra el título.
fn header_placeholder_style() -> Style {
    Style {
        flex_shrink: 0.0,
        size: Size {
            width: length(HEADER_BUTTON),
            height: length(HEADER_BUTTON),
        },
        ..Style::default()
    }
}

/// Contenedor flexible del título (grow 1 + basis 0 + min 0), centrado.
fn header_title_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        flex_grow: 1.0,
        flex_basis: length(0.0),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        ..Style::default()
    }
    .center()
}

/// Botón back: cuadrado fijo con contenido centrado (el paint lo hace círculo).
fn back_button_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        flex_shrink: 0.0,
        size: Size {
            width: length(HEADER_BUTTON),
            height: length(HEADER_BUTTON),
        },
        ..Style::default()
    }
    .center()
}

/// Estilo del área scrolleable: absorbe el alto restante y aplica el padding
/// horizontal/inferior del diseño.
fn scroll_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        flex_grow: 1.0,
        flex_basis: length(0.0),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        ..Style::default()
    }
    .pad_x(SCROLL_PAD_X)
    .pad_bottom(SCROLL_PAD_BOTTOM)
}

/// Tarjeta: columna que agrupa filas y separadores.
fn card_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Fila de tarjeta: alto fijo, chip + texto flexible + trailing.
fn row_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::CENTER,
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(ROW_HEIGHT),
        },
        gap: Size {
            width: length(ROW_GAP),
            height: zero(),
        },
        ..Style::default()
    }
    .pad_x(ROW_PAD_X)
}

/// Chip cuadrado de icono, contenido centrado.
fn chip_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        flex_shrink: 0.0,
        size: Size {
            width: length(CHIP_SIZE),
            height: length(CHIP_SIZE),
        },
        ..Style::default()
    }
    .center()
}

/// Texto flexible de una fila (grow 1 + basis 0 + min 0).
fn row_text_style() -> Style {
    Style {
        flex_grow: 1.0,
        flex_basis: length(0.0),
        flex_shrink: 0.0,
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        ..Style::default()
    }
}

/// Canvas de tamaño fijo (no participa del measure: el tamaño manda).
fn canvas_style(width: f32, height: f32) -> Style {
    Style {
        size: Size {
            width: length(width),
            height: length(height),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Separador entre filas: 1 px con sangría izquierda.
fn separator_style() -> Style {
    Style {
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(SEPARATOR_HEIGHT),
        },
        ..Style::default()
    }
    .margin_left(SEPARATOR_INSET)
}

/// Track del toggle: tamaño fijo, sin shrink.
fn toggle_track_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        flex_shrink: 0.0,
        size: Size {
            width: length(TOGGLE_W),
            height: length(TOGGLE_H),
        },
        ..Style::default()
    }
}

/// Knob del toggle: cuadrado fijo con margen izquierdo según el estado.
fn knob_style(left: f32) -> Style {
    Style {
        flex_shrink: 0.0,
        size: Size {
            width: length(KNOB_SIZE),
            height: length(KNOB_SIZE),
        },
        margin: Rect {
            left: length(left),
            top: length(KNOB_TOP),
            right: zero(),
            bottom: zero(),
        },
        ..Style::default()
    }
}

/// Barra de tabs: columna fija con hairline + fila.
fn tab_bar_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Hairline superior de la tab bar.
fn hairline_style() -> Style {
    Style {
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(TAB_HAIRLINE),
        },
        ..Style::default()
    }
}

/// Fila de tabs: alto fijo, cada tab reparte el ancho (grow 1).
fn tabs_row_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(TAB_BAR_HEIGHT),
        },
        ..Style::default()
    }
}

/// Un tab: columna flexible centrada.
fn tab_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        flex_grow: 1.0,
        flex_basis: length(0.0),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        gap: Size {
            width: zero(),
            height: length(TAB_GAP),
        },
        ..Style::default()
    }
    .center()
}

/// Pill verde del tab Pay: contenido agrupado y compacto.
fn tab_pill_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        gap: Size {
            width: zero(),
            height: length(TAB_GAP),
        },
        ..Style::default()
    }
    .center()
    .pad_x(TAB_PILL_PAD_X)
    .pad_y(TAB_PILL_PAD_Y)
}

/// `Paint::Solid` desde un hex de la paleta (el radio vive en el nodo).
fn solid(hex: u32) -> Paint {
    Paint::Solid {
        color: palette::rgb(hex),
    }
}

/// `Paint::Text` con peso explícito.
fn label_paint(content: &str, size: f32, color: [f32; 4], weight: f32) -> Paint {
    Paint::Text {
        content: String::from(content),
        font_size: size,
        color,
        family: None,
        weight: Some(weight),
    }
}

// ---------------------------------------------------------------------------
// Iconos (canvas de líneas)
// ---------------------------------------------------------------------------

/// Polilínea abierta: `k` puntos → `k − 1` segmentos.
fn polyline(points: &[(f32, f32)], color: [f32; 4], width: f32) -> Vec<CanvasLine> {
    points
        .windows(2)
        .map(|window| CanvasLine {
            x1: window[0].0,
            y1: window[0].1,
            x2: window[1].0,
            y2: window[1].1,
            width,
            color,
        })
        .collect()
}

/// Círculo aproximado por `n` segmentos (n + 1 puntos, cierre incluido).
fn circle_segments(
    cx: f32,
    cy: f32,
    r: f32,
    n: usize,
    color: [f32; 4],
    width: f32,
) -> Vec<CanvasLine> {
    let points: Vec<(f32, f32)> = (0..=n)
        .map(|i| {
            let angle = TAU * (i as f32) / (n as f32);
            (cx + r * angle.cos(), cy + r * angle.sin())
        })
        .collect();
    polyline(&points, color, width)
}

/// Puntos de un arco elíptico en grados (0° = derecha, sentido Y hacia abajo).
fn arc_points(
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    start_deg: f32,
    end_deg: f32,
    steps: usize,
) -> Vec<(f32, f32)> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let angle = (start_deg + (end_deg - start_deg) * t).to_radians();
            (cx + rx * angle.cos(), cy + ry * angle.sin())
        })
        .collect()
}

/// Chevron izquierdo cuadrado.
fn chevron_left(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    polyline(
        &[
            (0.66 * size, 0.2 * size),
            (0.34 * size, 0.5 * size),
            (0.66 * size, 0.8 * size),
        ],
        color,
        ICON_STROKE,
    )
}

/// Chevron derecho cuadrado (espejo del izquierdo).
fn chevron_right(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    polyline(
        &[
            (0.34 * size, 0.2 * size),
            (0.66 * size, 0.5 * size),
            (0.34 * size, 0.8 * size),
        ],
        color,
        ICON_STROKE,
    )
}

/// Campana: cúpula, arco superior, base y badajo.
fn bell(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = polyline(
        &[(0.2 * size, 0.68 * size), (0.2 * size, 0.5 * size)],
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &arc_points(
            0.5 * size,
            0.5 * size,
            0.3 * size,
            0.3 * size,
            200.0,
            340.0,
            4,
        ),
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.8 * size, 0.5 * size), (0.8 * size, 0.68 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.16 * size, 0.68 * size), (0.84 * size, 0.68 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.5 * size, 0.78 * size), (0.5 * size, 0.84 * size)],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Sol: círculo central + 8 rayos.
fn sun(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(0.5 * size, 0.5 * size, 0.22 * size, 24, color, ICON_STROKE);
    for i in 0..8 {
        let angle = TAU * (i as f32) / 8.0;
        lines.extend(polyline(
            &[
                (
                    0.5 * size + angle.cos() * 0.32 * size,
                    0.5 * size + angle.sin() * 0.32 * size,
                ),
                (
                    0.5 * size + angle.cos() * 0.42 * size,
                    0.5 * size + angle.sin() * 0.42 * size,
                ),
            ],
            color,
            ICON_STROKE,
        ));
    }
    lines
}

/// Globo: círculo + elipse vertical + ecuador.
fn globe(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(0.5 * size, 0.5 * size, 0.34 * size, 24, color, ICON_STROKE);
    let ellipse: Vec<(f32, f32)> = (0..=16)
        .map(|i| {
            let angle = TAU * (i as f32) / 16.0;
            (
                0.5 * size + angle.cos() * 0.14 * size,
                0.5 * size + angle.sin() * 0.34 * size,
            )
        })
        .collect();
    lines.extend(polyline(&ellipse, color, ICON_STROKE));
    lines.extend(polyline(
        &[(0.16 * size, 0.5 * size), (0.84 * size, 0.5 * size)],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Cara sonriente: círculo, dos ojos y sonrisa.
fn smiley(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(0.5 * size, 0.5 * size, 0.34 * size, 24, color, ICON_STROKE);
    lines.extend(polyline(
        &[(0.38 * size, 0.4 * size), (0.38 * size, 0.46 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.62 * size, 0.4 * size), (0.62 * size, 0.46 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &arc_points(
            0.5 * size,
            0.52 * size,
            0.18 * size,
            0.18 * size * 0.9,
            30.0,
            150.0,
            6,
        ),
        color,
        ICON_STROKE,
    ));
    lines
}

/// Smartphone: contorno redondeado aproximado + botón inferior.
fn smartphone(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = polyline(
        &[
            (0.3 * size, 0.16 * size),
            (0.7 * size, 0.16 * size),
            (0.7 * size, 0.84 * size),
            (0.3 * size, 0.84 * size),
            (0.3 * size, 0.16 * size),
        ],
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &[(0.44 * size, 0.74 * size), (0.56 * size, 0.74 * size)],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Llave: anillo + mango + dos dientes.
fn key(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(
        0.32 * size,
        0.38 * size,
        0.14 * size,
        20,
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &[(0.42 * size, 0.48 * size), (0.78 * size, 0.76 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.66 * size, 0.64 * size), (0.74 * size, 0.58 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.72 * size, 0.7 * size), (0.8 * size, 0.64 * size)],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Círculo con check.
fn check_circle(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(0.5 * size, 0.5 * size, 0.34 * size, 24, color, ICON_STROKE);
    lines.extend(polyline(
        &[
            (0.32 * size, 0.52 * size),
            (0.45 * size, 0.64 * size),
            (0.68 * size, 0.38 * size),
        ],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Huella: tres arcos concéntricos.
fn fingerprint(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = Vec::new();
    for radius in [0.12, 0.22, 0.32] {
        lines.extend(polyline(
            &arc_points(
                0.5 * size,
                0.55 * size,
                radius * size,
                radius * size,
                200.0,
                340.0,
                8,
            ),
            color,
            ICON_STROKE,
        ));
    }
    lines
}

/// Flecha hacia arriba.
fn arrow_up(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = polyline(
        &[(0.5 * size, 0.2 * size), (0.5 * size, 0.8 * size)],
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &[
            (0.34 * size, 0.36 * size),
            (0.5 * size, 0.2 * size),
            (0.66 * size, 0.36 * size),
        ],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Casa: techo, paredes y puerta.
fn house(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = polyline(
        &[
            (0.18 * size, 0.5 * size),
            (0.5 * size, 0.22 * size),
            (0.82 * size, 0.5 * size),
        ],
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &[
            (0.28 * size, 0.42 * size),
            (0.28 * size, 0.8 * size),
            (0.72 * size, 0.8 * size),
            (0.72 * size, 0.42 * size),
        ],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[
            (0.44 * size, 0.8 * size),
            (0.44 * size, 0.6 * size),
            (0.56 * size, 0.6 * size),
            (0.56 * size, 0.8 * size),
        ],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Reloj: esfera + agujas.
fn clock(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(0.5 * size, 0.5 * size, 0.34 * size, 24, color, ICON_STROKE);
    lines.extend(polyline(
        &[(0.5 * size, 0.3 * size), (0.5 * size, 0.52 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.5 * size, 0.52 * size), (0.64 * size, 0.6 * size)],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Transferencia: dos flechas horizontales opuestas.
fn transfer(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = polyline(
        &[(0.2 * size, 0.38 * size), (0.8 * size, 0.38 * size)],
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &[
            (0.66 * size, 0.26 * size),
            (0.8 * size, 0.38 * size),
            (0.66 * size, 0.5 * size),
        ],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[(0.8 * size, 0.62 * size), (0.2 * size, 0.62 * size)],
        color,
        ICON_STROKE,
    ));
    lines.extend(polyline(
        &[
            (0.34 * size, 0.5 * size),
            (0.2 * size, 0.62 * size),
            (0.34 * size, 0.74 * size),
        ],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Lupa: círculo + mango diagonal.
fn magnifier(size: f32, color: [f32; 4]) -> Vec<CanvasLine> {
    let mut lines = circle_segments(
        0.42 * size,
        0.42 * size,
        0.24 * size,
        24,
        color,
        ICON_STROKE,
    );
    lines.extend(polyline(
        &[(0.6 * size, 0.6 * size), (0.8 * size, 0.8 * size)],
        color,
        ICON_STROKE,
    ));
    lines
}

/// Buffer cuadrado de un icono.
fn icon_buffer(kind: IconKind, size: f32, color: [f32; 4]) -> CanvasBuffer {
    let lines = match kind {
        IconKind::ChevronLeft => chevron_left(size, color),
        IconKind::ChevronRight => chevron_right(size, color),
        IconKind::Bell => bell(size, color),
        IconKind::Sun => sun(size, color),
        IconKind::Globe => globe(size, color),
        IconKind::Smiley => smiley(size, color),
        IconKind::Smartphone => smartphone(size, color),
        IconKind::Key => key(size, color),
        IconKind::CheckCircle => check_circle(size, color),
        IconKind::Fingerprint => fingerprint(size, color),
        IconKind::ArrowUp => arrow_up(size, color),
        IconKind::House => house(size, color),
        IconKind::Clock => clock(size, color),
        IconKind::Transfer => transfer(size, color),
        IconKind::Magnifier => magnifier(size, color),
    };
    CanvasBuffer {
        width: size,
        height: size,
        lines,
    }
}

/// Buffer rectangular de un chevron izquierdo (botón back 9×16).
fn chevron_left_buffer(width: f32, height: f32, color: [f32; 4]) -> CanvasBuffer {
    CanvasBuffer {
        width,
        height,
        lines: polyline(
            &[
                (0.66 * width, 0.2 * height),
                (0.34 * width, 0.5 * height),
                (0.66 * width, 0.8 * height),
            ],
            color,
            ICON_STROKE,
        ),
    }
}

/// Buffer rectangular de un chevron derecho (trailing 8×14).
fn chevron_right_buffer(width: f32, height: f32, color: [f32; 4]) -> CanvasBuffer {
    CanvasBuffer {
        width,
        height,
        lines: polyline(
            &[
                (0.34 * width, 0.2 * height),
                (0.66 * width, 0.5 * height),
                (0.34 * width, 0.8 * height),
            ],
            color,
            ICON_STROKE,
        ),
    }
}

// ---------------------------------------------------------------------------
// Composición de widgets
// ---------------------------------------------------------------------------

/// Monta un canvas de tamaño libre con un buffer ya construido.
fn mount_canvas(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    width: f32,
    height: f32,
    buffer: CanvasBuffer,
) -> (WidgetId, CanvasHandle) {
    let handle = tree.canvases_mut().create();
    tree.canvases_mut().set_lines(handle, buffer);
    let id = mount_container(
        tree,
        scope,
        parent,
        ContainerProps {
            style: canvas_style(width, height),
            paint: Paint::Canvas { handle },
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();
    (id, handle)
}

/// Monta un icono cuadrado desde [`icon_buffer`].
fn mount_icon(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    kind: IconKind,
    size: f32,
    color: [f32; 4],
) -> (WidgetId, CanvasHandle) {
    mount_canvas(
        tree,
        scope,
        parent,
        size,
        size,
        icon_buffer(kind, size, color),
    )
}

/// Monta un texto hoja con estilo por defecto de label.
fn mount_label(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    content: &str,
    font_size: f32,
    color: [f32; 4],
    weight: f32,
) -> WidgetId {
    mount_text(
        tree,
        scope,
        parent,
        content,
        label_style(),
        label_paint(content, font_size, color, weight),
    )
    .id()
}

/// Instala el feedback de hover: `PRESSED` al entrar, paint base al salir.
fn attach_hover(tree: &mut WidgetTree, id: WidgetId, base: Paint, radius: f32) {
    tree.set_corner_radius(id, radius);
    tree.set_on_hover_enter(
        id,
        Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
            tree.set_paint(id, solid(palette::PRESSED));
        }),
    );
    tree.set_on_hover_leave(
        id,
        Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
            tree.set_paint(id, base.clone());
        }),
    );
}

/// Header: placeholder + título centrado + botón back.
fn mount_header(tree: &mut WidgetTree, scope: &Scope, root: WidgetId) -> WidgetId {
    let header = mount_container(
        tree,
        scope,
        Some(root),
        ContainerProps {
            style: header_style(),
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();

    // Placeholder invisible: equilibra el ancho del botón back para que el
    // título quede centrado de verdad respecto a la pantalla.
    let _placeholder = mount_container(
        tree,
        scope,
        Some(header),
        ContainerProps {
            style: header_placeholder_style(),
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    );

    let title_area = mount_container(
        tree,
        scope,
        Some(header),
        ContainerProps {
            style: header_title_style(),
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();
    let _title = mount_label(
        tree,
        scope,
        Some(title_area),
        TITLE,
        HEADER_TITLE_FONT,
        palette::rgb(palette::TEXT),
        700.0,
    );

    let back = mount_container(
        tree,
        scope,
        Some(header),
        ContainerProps {
            style: back_button_style(),
            paint: solid(palette::CARD),
            corner_radius: BACK_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();
    let _ = mount_canvas(
        tree,
        scope,
        Some(back),
        BACK_CHEVRON_W,
        BACK_CHEVRON_H,
        chevron_left_buffer(BACK_CHEVRON_W, BACK_CHEVRON_H, palette::rgb(palette::TEXT)),
    );
    attach_hover(tree, back, solid(palette::CARD), BACK_RADIUS);

    header
}

/// Parámetros visuales de una cabecera de sección.
struct SectionLabelSpec<'a> {
    content: &'a str,
    font_size: f32,
    color: [f32; 4],
    weight: f32,
    margin_top: f32,
    margin_bottom: f32,
}

/// Cabecera de sección con márgenes verticales.
fn mount_section_label(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    spec: SectionLabelSpec<'_>,
) -> WidgetId {
    let style = label_style()
        .margin_top(spec.margin_top)
        .margin_bottom(spec.margin_bottom);
    mount_text(
        tree,
        scope,
        Some(parent),
        spec.content,
        style,
        label_paint(spec.content, spec.font_size, spec.color, spec.weight),
    )
    .id()
}

/// Monta un toggle con su knob y conecta el click de inversión. Devuelve el
/// track (zona clicable).
fn mount_toggle(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    state: &UiState,
) -> WidgetId {
    let on = state.face_on.get();
    let track = mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps {
            style: toggle_track_style(),
            paint: solid(if on {
                palette::GREEN
            } else {
                palette::TOGGLE_OFF
            }),
            corner_radius: TOGGLE_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();
    let knob = mount_container(
        tree,
        scope,
        Some(track),
        ContainerProps {
            style: knob_style(if on { KNOB_ON_X } else { KNOB_OFF_X }),
            paint: solid(palette::CARD),
            corner_radius: KNOB_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();

    *state.toggle_track.borrow_mut() = Some(track);
    *state.toggle_knob.borrow_mut() = Some(knob);

    let face = state.face_on.clone();
    tree.set_on_click(
        track,
        Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
            let next = !face.get();
            face.set(next);
            tree.set_paint(
                track,
                solid(if next {
                    palette::GREEN
                } else {
                    palette::TOGGLE_OFF
                }),
            );
            tree.set_style(knob, knob_style(if next { KNOB_ON_X } else { KNOB_OFF_X }));
        }),
    );

    track
}

/// Monta una fila de tarjeta (chip + texto + trailing).
fn mount_row(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    spec: RowSpec,
    state: &UiState,
) -> WidgetId {
    let row = mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps {
            style: row_style(),
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();
    // Las filas interiores no llevan radio: el feedback de hover es un
    // rectángulo cuadrado a propósito (decisión documentada en la spec).
    attach_hover(tree, row, Paint::None, 0.0);

    let chip = mount_container(
        tree,
        scope,
        Some(row),
        ContainerProps {
            style: chip_style(),
            paint: solid(palette::CHIP),
            corner_radius: CHIP_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();
    let _ = mount_icon(
        tree,
        scope,
        Some(chip),
        spec.icon,
        ICON_SIZE,
        palette::rgb(palette::TEXT),
    );

    let _text = mount_text(
        tree,
        scope,
        Some(row),
        spec.label,
        row_text_style(),
        label_paint(
            spec.label,
            ROW_FONT,
            palette::rgb(palette::TEXT),
            ROW_WEIGHT,
        ),
    );

    match spec.trailing {
        Trailing::Chevron => {
            let _ = mount_canvas(
                tree,
                scope,
                Some(row),
                ROW_CHEVRON_W,
                ROW_CHEVRON_H,
                chevron_right_buffer(ROW_CHEVRON_W, ROW_CHEVRON_H, palette::rgb(palette::CHEVRON)),
            );
        }
        Trailing::Toggle => {
            let _ = mount_toggle(tree, scope, row, state);
        }
        Trailing::None => {}
    }

    row
}

/// Separador de una tarjeta (1 px, sangrado a 64 px).
fn mount_separator(tree: &mut WidgetTree, scope: &Scope, card: WidgetId) -> WidgetId {
    mount_container(
        tree,
        scope,
        Some(card),
        ContainerProps {
            style: separator_style(),
            paint: solid(palette::SEP),
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id()
}

/// Monta una tarjeta completa con separadores entre filas.
fn mount_card(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    rows: &[RowSpec],
    state: &UiState,
) -> WidgetId {
    let card = mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps {
            style: card_style(),
            paint: solid(palette::CARD),
            corner_radius: CARD_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();

    for (index, spec) in rows.iter().enumerate() {
        let _row = mount_row(tree, scope, card, *spec, state);
        if index + 1 < rows.len() {
            let _separator = mount_separator(tree, scope, card);
        }
    }

    card
}

/// Monta el icono y el label de un tab dentro de `parent`.
fn mount_tab_icon_and_label(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    tab: Tab,
    color: [f32; 4],
) -> (WidgetId, CanvasHandle) {
    let (_, canvas) = mount_icon(tree, scope, Some(parent), tab.icon(), TAB_ICON_SIZE, color);
    let label = mount_text(
        tree,
        scope,
        Some(parent),
        tab.label(),
        label_style(),
        label_paint(tab.label(), TAB_FONT, color, 500.0),
    )
    .id();
    (label, canvas)
}

/// Monta un tab (con pill verde si es Pay) y devuelve sus handles.
fn mount_tab(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    tab: Tab,
    color: [f32; 4],
) -> TabParts {
    let id = mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps {
            style: tab_style(),
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();

    let (label, canvas) = if tab == Tab::Pay {
        let pill = mount_container(
            tree,
            scope,
            Some(id),
            ContainerProps {
                style: tab_pill_style(),
                paint: solid(palette::GREEN_SOFT),
                corner_radius: TAB_PILL_RADIUS,
                border: None,
                children: Vec::new(),
                scroll: None,
            },
        )
        .id();
        mount_tab_icon_and_label(tree, scope, pill, tab, color)
    } else {
        mount_tab_icon_and_label(tree, scope, id, tab, color)
    };

    TabParts { id, label, canvas }
}

/// Color de un tab según el activo: Pay siempre verde; Home/History/Search
/// negros si están activos y grises si no.
fn tab_color(tab: Tab, active: Tab) -> [f32; 4] {
    if tab == Tab::Pay {
        palette::rgb(palette::GREEN)
    } else if tab == active {
        palette::rgb(palette::TEXT)
    } else {
        palette::rgb(palette::TAB_GRAY)
    }
}

/// Recolorea TODOS los tabs (labels + buffers de icono) para `active`.
fn select_tab(tree: &mut WidgetTree, active: &Rc<Cell<Tab>>, selected: Tab, tabs: [TabParts; 4]) {
    if active.get() == selected {
        return;
    }
    active.set(selected);
    let active_now = active.get();
    for (index, tab) in TABS.iter().enumerate() {
        let color = tab_color(*tab, active_now);
        tree.set_paint(
            tabs[index].label,
            label_paint(tab.label(), TAB_FONT, color, 500.0),
        );
        tree.canvases_mut().set_lines(
            tabs[index].canvas,
            icon_buffer(tab.icon(), TAB_ICON_SIZE, color),
        );
    }
}

/// Barra inferior: hairline + fila de cuatro tabs con click y hover.
fn mount_tab_bar(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    state: &UiState,
) -> (WidgetId, [TabParts; 4]) {
    let bar = mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps {
            style: tab_bar_style(),
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();

    let _hairline = mount_container(
        tree,
        scope,
        Some(bar),
        ContainerProps {
            style: hairline_style(),
            paint: solid(palette::HAIRLINE),
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    );

    let row = mount_container(
        tree,
        scope,
        Some(bar),
        ContainerProps {
            style: tabs_row_style(),
            paint: solid(palette::CARD),
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    )
    .id();

    let active_now = state.active_tab.get();
    let tabs: [TabParts; 4] = [
        mount_tab(tree, scope, row, TABS[0], tab_color(TABS[0], active_now)),
        mount_tab(tree, scope, row, TABS[1], tab_color(TABS[1], active_now)),
        mount_tab(tree, scope, row, TABS[2], tab_color(TABS[2], active_now)),
        mount_tab(tree, scope, row, TABS[3], tab_color(TABS[3], active_now)),
    ];

    for (index, tab) in TABS.iter().enumerate() {
        let active = state.active_tab.clone();
        let selected = *tab;
        tree.set_on_click(
            tabs[index].id,
            Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                select_tab(tree, &active, selected, tabs);
            }),
        );
        attach_hover(tree, tabs[index].id, Paint::None, TAB_HOVER_RADIUS);
    }

    (bar, tabs)
}

/// Contenido scrolleable: cabeceras de sección y las tres tarjetas.
fn mount_scroll_content(tree: &mut WidgetTree, scope: &Scope, scroll: WidgetId, state: &UiState) {
    let _general = mount_section_label(
        tree,
        scope,
        scroll,
        SectionLabelSpec {
            content: "General",
            font_size: SMALL_SECTION_FONT,
            color: palette::rgb(palette::LABEL_GRAY),
            weight: SMALL_SECTION_WEIGHT,
            margin_top: 8.0,
            margin_bottom: 8.0,
        },
    );
    let _card1 = mount_card(tree, scope, scroll, &GENERAL_ROWS, state);

    let _security = mount_section_label(
        tree,
        scope,
        scroll,
        SectionLabelSpec {
            content: "Security",
            font_size: SECTION_FONT,
            color: palette::rgb(palette::LABEL_DARK),
            weight: SECTION_WEIGHT,
            margin_top: 20.0,
            margin_bottom: 8.0,
        },
    );
    let _card2 = mount_card(tree, scope, scroll, &SECURITY_ROWS, state);

    let _payments = mount_section_label(
        tree,
        scope,
        scroll,
        SectionLabelSpec {
            content: "Payments & Transfers",
            font_size: SECTION_FONT,
            color: palette::rgb(palette::LABEL_DARK),
            weight: SECTION_WEIGHT,
            margin_top: 20.0,
            margin_bottom: 8.0,
        },
    );
    let _card3 = mount_card(tree, scope, scroll, &PAYMENT_ROWS, state);
}

// ---------------------------------------------------------------------------
// Follower de safe area
// ---------------------------------------------------------------------------

/// ¿Algún lado difiere más allá de [`SAFE_AREA_EPSILON`]?
fn changed(previous: &[f32; 4], next: &[f32; 4]) -> bool {
    previous
        .iter()
        .zip(next.iter())
        .any(|(a, b)| (b - a).abs() > SAFE_AREA_EPSILON)
}

/// Resuelve un `LengthPercentage` a px (los porcentajes se toman como 0: el
/// padding base de esta demo siempre es `length`, así que no ocurre).
fn padding_px(value: LengthPercentage) -> f32 {
    match value.expand() {
        ExpandedLengthPercentage::Length(px) => px,
        ExpandedLengthPercentage::Percent(_) => 0.0,
    }
}

/// Un frame del follower: si la safe area no cambió (±epsilon) no toca nada;
/// si cambió, re-estila la raíz con `padding = base + inset` por lado.
fn safe_area_tick(
    tree: &mut WidgetTree,
    root: WidgetId,
    last: &RefCell<[f32; 4]>,
    base_padding: Rect<LengthPercentage>,
    safe_area: [f32; 4],
) -> bool {
    if !changed(&last.borrow(), &safe_area) {
        return false;
    }

    let mut style = tree.style(root).clone();
    style.padding = Rect {
        left: length(padding_px(base_padding.left) + safe_area[0]),
        top: length(padding_px(base_padding.top) + safe_area[1]),
        right: length(padding_px(base_padding.right) + safe_area[2]),
        bottom: length(padding_px(base_padding.bottom) + safe_area[3]),
    };
    tree.set_style(root, style);
    *last.borrow_mut() = safe_area;
    true
}

/// Handler `on_frame` del follower de safe area.
fn make_frame_handler(
    root_slot: Rc<RefCell<Option<WidgetId>>>,
    last_safe: Rc<RefCell<[f32; 4]>>,
) -> FrameHandler {
    let base_padding = root_style().padding;
    Box::new(move |tree, info| {
        let Some(root) = *root_slot.borrow() else {
            return false;
        };
        safe_area_tick(tree, root, &last_safe, base_padding, info.safe_area)
    })
}

// ---------------------------------------------------------------------------
// Build
// ---------------------------------------------------------------------------

/// Construye la pantalla completa y devuelve los handles usados por los tests.
fn build(tree: &mut WidgetTree, state: UiState) -> Handles {
    let scope = Scope::new();

    let root = tree.create_widget(None, root_style(), solid(palette::BG));
    let _ = scope.own_in(tree, root).expect("scope vinculado al árbol");

    let _header = mount_header(tree, &scope, root);

    let scroll = tree.create_widget(Some(root), scroll_style(), Paint::None);
    tree.set_scrollable(scroll, true);
    mount_scroll_content(tree, &scope, scroll, &state);

    let (_tab_bar, tabs) = mount_tab_bar(tree, &scope, root, &state);

    Handles {
        root,
        scroll,
        tabs,
        state,
    }
}

/// Construye la UI con estado nuevo (camino de producción).
fn build_with(tree: &mut WidgetTree) -> WidgetId {
    build(tree, UiState::new()).root
}

/// Construye la [`EngineConfig`] de demo18: la comparten el binario desktop
/// (`main.rs`) y el entry point Android (`lib.rs`).
///
/// El builder guarda la raíz en un slot compartido con el `FrameHandler`, que
/// amplía su padding con los insets de safe area cuando cambian. No hay
/// overlays ni IME: la pantalla no tiene campos de texto ni diálogos.
#[must_use]
pub fn demo_config() -> EngineConfig {
    let root_slot: Rc<RefCell<Option<WidgetId>>> = Rc::new(RefCell::new(None));
    let last_safe: Rc<RefCell<[f32; 4]>> = Rc::new(RefCell::new([-1.0_f32; 4]));
    let build_root_slot = Rc::clone(&root_slot);

    EngineConfig {
        title: String::from("Settings — demo18"),
        clear_color: palette::rgb(palette::BG),
        build_ui: Some(Box::new(move |tree| {
            let root = build_with(tree);
            *build_root_slot.borrow_mut() = Some(root);
        })),
        ..Default::default()
    }
    .with_frame(make_frame_handler(root_slot, last_safe))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use engine::FrameInfo;

    /// Construye la UI y computa el layout en la viewport dada.
    fn build_at(width: f32, height: f32) -> (WidgetTree, Handles) {
        let mut tree = WidgetTree::new();
        let handles = build(&mut tree, UiState::new());
        tree.compute_layout(handles.root, Size { width, height });
        (tree, handles)
    }

    /// Color de un `Paint::Solid` (o transparente si no lo es).
    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color, .. } => *color,
            _ => [0.0; 4],
        }
    }

    /// Color de un `Paint::Text` (o transparente si no lo es).
    fn text_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Text { color, .. } => *color,
            _ => [0.0; 4],
        }
    }

    /// `FrameInfo` sintético: solo importa `safe_area`; el resto a cero.
    fn frame(safe_area: [f32; 4]) -> FrameInfo {
        FrameInfo {
            dt: 0.0,
            elapsed: 0.0,
            frame: 0,
            viewport: [390.0, 844.0],
            safe_area,
            keyboard_inset: 0.0,
        }
    }

    /// 1. Todos los `IconKind` producen un buffer cuadrado con líneas.
    #[test]
    fn every_icon_kind_produces_lines() {
        let kinds = [
            IconKind::ChevronLeft,
            IconKind::ChevronRight,
            IconKind::Bell,
            IconKind::Sun,
            IconKind::Globe,
            IconKind::Smiley,
            IconKind::Smartphone,
            IconKind::Key,
            IconKind::CheckCircle,
            IconKind::Fingerprint,
            IconKind::ArrowUp,
            IconKind::House,
            IconKind::Clock,
            IconKind::Transfer,
            IconKind::Magnifier,
        ];
        for kind in kinds {
            let buffer = icon_buffer(kind, ICON_SIZE, palette::rgb(palette::TEXT));
            assert_eq!(
                (buffer.width, buffer.height),
                (ICON_SIZE, ICON_SIZE),
                "{kind:?}: buffer cuadrado"
            );
            assert!(!buffer.lines.is_empty(), "{kind:?}: el icono tiene líneas");
        }
    }

    /// 2. La paleta decodifica RGBA opaco y canales esperados.
    #[test]
    fn palette_rgb_is_opaque_and_decodes_hex() {
        let bg = palette::rgb(palette::BG);
        assert_eq!(bg[3], 1.0, "alpha opaco");
        assert!((bg[0] - 0xF2 as f32 / 255.0).abs() < 1e-6, "canal rojo");
        assert!((bg[1] - 0xF2 as f32 / 255.0).abs() < 1e-6, "canal verde");
        assert!((bg[2] - 0xF7 as f32 / 255.0).abs() < 1e-6, "canal azul");
    }

    /// 3. Estilos clave: tarjeta columna, fila de 60 px y toggle 51×31.
    #[test]
    fn key_styles_match_the_spec() {
        assert_eq!(card_style().flex_direction, FlexDirection::Column);
        let row = row_style();
        assert_eq!(row.size.height, length(ROW_HEIGHT));
        assert_eq!(row.padding.left, length(ROW_PAD_X));
        assert_eq!(row.align_items, AlignItems::CENTER);
        let track = toggle_track_style();
        assert_eq!(track.size.width, length(TOGGLE_W));
        assert_eq!(track.size.height, length(TOGGLE_H));
        assert_eq!(knob_style(KNOB_ON_X).margin.left, length(KNOB_ON_X));
        assert_eq!(knob_style(KNOB_OFF_X).margin.left, length(KNOB_OFF_X));
    }

    /// 4. El build crea la jerarquía: raíz con header + scroll + tab bar, y
    ///    las tarjetas con sus separadores.
    #[test]
    fn build_creates_full_hierarchy() {
        let (tree, handles) = build_at(390.0, 844.0);
        let root_children = tree.children(handles.root);
        assert_eq!(root_children.len(), 3, "header + scroll + tab bar");
        assert_eq!(
            tree.children(handles.scroll).len(),
            6,
            "3 cabeceras + 3 tarjetas"
        );
        assert_eq!(
            tree.children(handles.tabs[0].id).len(),
            2,
            "icono + label en Home"
        );
    }

    /// 5. El toggle invierte estado, paint y posición del knob.
    #[test]
    fn toggle_click_flips_face_id() {
        let (mut tree, handles) = build_at(390.0, 844.0);
        let track = handles
            .state
            .toggle_track
            .borrow()
            .expect("toggle montado en la tarjeta Security");
        let knob = handles.state.toggle_knob.borrow().expect("knob montado");

        assert_eq!(
            solid_color(&tree, track),
            palette::rgb(palette::GREEN),
            "Face ID arranca encendido"
        );

        tree.invoke_on_click(track);
        assert!(!handles.state.face_on.get(), "primer click apaga");
        assert_eq!(
            solid_color(&tree, track),
            palette::rgb(palette::TOGGLE_OFF),
            "track apagado"
        );
        assert_eq!(
            tree.style(knob).margin.left,
            length(KNOB_OFF_X),
            "knob a la izquierda"
        );

        tree.invoke_on_click(track);
        assert!(handles.state.face_on.get(), "segundo click enciende");
        assert_eq!(
            solid_color(&tree, track),
            palette::rgb(palette::GREEN),
            "track encendido"
        );
        assert_eq!(
            tree.style(knob).margin.left,
            length(KNOB_ON_X),
            "knob a la derecha"
        );
    }

    /// 6. Cambiar de tab recolorea labels e iconos: Pay siempre verde.
    #[test]
    fn tab_click_recolors_labels_and_icons() {
        let (mut tree, handles) = build_at(390.0, 844.0);
        let home = handles.tabs[0];
        let history = handles.tabs[1];
        let pay = handles.tabs[2];

        assert_eq!(
            text_color(&tree, home.label),
            palette::rgb(palette::TEXT),
            "Home activo"
        );
        assert_eq!(
            text_color(&tree, history.label),
            palette::rgb(palette::TAB_GRAY),
            "History inactivo"
        );
        assert_eq!(
            text_color(&tree, pay.label),
            palette::rgb(palette::GREEN),
            "Pay siempre verde"
        );

        tree.invoke_on_click(history.id);
        assert_eq!(
            handles.state.active_tab.get(),
            Tab::History,
            "History activo"
        );
        assert_eq!(
            text_color(&tree, history.label),
            palette::rgb(palette::TEXT),
            "History pasa a negro"
        );
        assert_eq!(
            text_color(&tree, home.label),
            palette::rgb(palette::TAB_GRAY),
            "Home pasa a gris"
        );
        assert_eq!(
            text_color(&tree, pay.label),
            palette::rgb(palette::GREEN),
            "Pay sigue verde"
        );

        // El buffer del icono de History se regeneró con el color activo.
        let lines = tree
            .canvases()
            .lines(history.canvas)
            .expect("canvas del tab History");
        assert_eq!(
            lines.first().map(|line| line.color),
            Some(palette::rgb(palette::TEXT)),
            "icono de History recoloreado"
        );
    }

    /// 7. Hover en un tab aplica PRESSED y al salir restaura el paint base.
    #[test]
    fn tab_hover_feedback_round_trips() {
        let (mut tree, handles) = build_at(390.0, 844.0);
        let tab = handles.tabs[3].id;

        tree.invoke_on_hover_enter(tab);
        assert_eq!(
            solid_color(&tree, tab),
            palette::rgb(palette::PRESSED),
            "hover pinta PRESSED"
        );

        tree.invoke_on_hover_leave(tab);
        assert!(
            matches!(tree.paint(tab), Paint::None),
            "al salir vuelve al paint base (None)"
        );
    }

    /// 8. El frame handler aplica la safe area al padding de la raíz y no
    ///    vuelve a mutar si los insets no cambian.
    #[test]
    fn safe_area_pads_root_once() {
        let (mut tree, handles) = build_at(390.0, 844.0);
        let last = RefCell::new([-1.0_f32; 4]);
        let base = root_style().padding;

        assert!(
            safe_area_tick(
                &mut tree,
                handles.root,
                &last,
                base,
                [10.0, 20.0, 10.0, 30.0]
            ),
            "primer frame aplica insets"
        );
        let style = tree.style(handles.root);
        assert_eq!(style.padding.left, length(10.0));
        assert_eq!(style.padding.top, length(20.0));
        assert_eq!(style.padding.right, length(10.0));
        assert_eq!(style.padding.bottom, length(30.0));

        assert!(
            !safe_area_tick(
                &mut tree,
                handles.root,
                &last,
                base,
                [10.0, 20.0, 10.0, 30.0]
            ),
            "mismos insets: no-op"
        );

        // El paint de la raíz sigue siendo el fondo full-bleed.
        assert_eq!(solid_color(&tree, handles.root), palette::rgb(palette::BG));
        let _ = frame([0.0; 4]);
    }
}
