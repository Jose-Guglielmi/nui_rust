//! Documento declarativo de UI: la fuente de verdad del protocolo ui-mcp.
//!
//! Una IA cliente describe la UI como un [`Document`](crate::doc::Document)
//! (árbol de [`Node`](crate::doc::Node) con
//! [`StyleSpec`](crate::doc::StyleSpec) flexbox y
//! [`PaintSpec`](crate::doc::PaintSpec) de pintado). El servidor mantiene la
//! copia AUTORITATIVA del documento, aplica
//! [`Mutation`](crate::doc::Mutation)s con
//! [`Document::apply_mutation`](crate::doc::Document::apply_mutation) y envía
//! el documento completo al visor, que
//! lo convierte a widgets reales con [`crate::apply::rebuild`].
//!
//! ## Conversiones al motor
//!
//! * [`StyleSpec::to_taffy`](crate::doc::StyleSpec::to_taffy) — sigue el
//!   precedente de
//!   `engine::state::StyleSpec::to_taffy` (`engine/src/state/binding.rs`):
//!   campos `None` = default de taffy; el `taffy::Style` resultante SOLO se
//!   construye en el hilo que muta el árbol. La dirección por defecto la
//!   aporta la faceta del nodo (`NodeKind::Column`/`Row`); un
//!   `StyleSpec.direction: Some(..)` la pisa.
//! * [`PaintSpec::to_paint`](crate::doc::PaintSpec::to_paint) — defaults:
//!   `font_size` 14.0, color blanco
//!   (RGBA sRGB `0..1`), `weight: None` (= 400 en el motor). Las variantes
//!   [`PaintSpec::Texture`](crate::doc::PaintSpec::Texture) y
//!   [`PaintSpec::Canvas`](crate::doc::PaintSpec::Canvas) se ACEPTAN en el
//!   documento pero se degradan a `Paint::None` en v1 (la subida real vía
//!   `TextureStore`/`CanvasStore` queda para una fase posterior).
//!
//! ## Receta de layout (para la IA que genera documentos)
//!
//! El flexbox de taffy aplica la semántica CSS completa; dos reglas cubren
//! casi todos los casos:
//!
//! * **Elemento de tamaño FIJO dentro de un contenedor** (p. ej. los items
//!   de una lista `scrollable: Some(true)`): fija además
//!   `flex_shrink: Some(0.0)`. Sin ello, cuando el contenido excede al
//!   contenedor taffy ENCOGE los items (default CSS `flex-shrink: 1.0`),
//!   desaparece el overflow y el contenedor reporta `scroll_max == 0`.
//! * **Elemento FLEXIBLE** (que llene el espacio restante):
//!   `flex_grow: Some(1.0)` + `flex_basis` ausente (Auto) +
//!   `min_width`/`min_height` ausentes (Auto).
//!
//! Los tests del crate (`rebuild_aplica_scrollable` en `apply.rs`,
//! `snapshot_reporta_scroll_cuando_aplica` en `snapshot.rs` y los de
//! `tests/apply_headless.rs`) son ejemplos canónicos de la primera regla.
//!
//! ## Validación
//!
//! [`Document::validate`](crate::doc::Document::validate) rechaza claves
//! duplicadas en todo el árbol,
//! profundidad mayor que [`MAX_TREE_DEPTH`](crate::doc::MAX_TREE_DEPTH),
//! dimensiones no finitas
//! (NaN/infinito) o negativas, porcentajes fuera de `0..=1`, tamaños de
//! fuente no positivos y pesos CSS fuera de 100..=900. `validate` es la
//! frontera: el visor puede asumir documentos válidos.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use engine::taffy::{
    AlignItems, Dimension as TaffyDimension, FlexDirection, JustifyContent, LengthPercentage,
    LengthPercentageAuto, Rect as TaffyRect, Size as TaffySize, Style,
};
// Función libre `percent` de style_helpers: el workspace la usa en todo el
// árbol (tree.rs, demos) a diferencia del constructor `Dimension::percent`.
use engine::taffy::style_helpers::percent;

/// Clave lógica de un nodo dentro del documento (estable entre mutaciones;
/// NO existe dentro del `WidgetTree` del motor, que usa ids generacionales).
pub type NodeKey = String;

/// RGBA sRGB con componentes `0.0..=1.0` (misma convención que
/// `engine::Paint`; la conversión a lineal la hace el motor al empaquetar).
pub type Rgba = [f32; 4];

/// Profundidad máxima del árbol del documento (la raíz cuenta como 1).
pub const MAX_TREE_DEPTH: usize = 64;

/// Tamaño de fuente por defecto (px lógicos) de [`PaintSpec::Text`].
pub const DEFAULT_FONT_SIZE: f32 = 14.0;

/// Color por defecto (blanco, RGBA sRGB) de [`PaintSpec::Text`].
pub const DEFAULT_TEXT_COLOR: Rgba = [1.0, 1.0, 1.0, 1.0];

/// Dimensión tipada del documento: auto, píxeles lógicos o porcentaje.
///
/// `Percent` es una FRACCIÓN `0.0..=1.0` (0.5 = 50%), la misma unidad que
/// consume `taffy::Dimension::percent`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Dimension {
    /// Auto (el flexbox decide).
    Auto,
    /// Píxeles lógicos.
    Px(f32),
    /// Porcentaje como fracción `0.0..=1.0` del contenedor.
    Percent(f32),
}

/// Eje principal del contenedor flexible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    /// Fila (hijos en horizontal).
    Row,
    /// Columna (hijos en vertical).
    Column,
}

/// Justificación del eje principal (`justify_content` de flexbox).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Justify {
    /// Al inicio del eje principal.
    Start,
    /// Centrado.
    Center,
    /// Al final del eje principal.
    End,
    /// Espaciado uniforme entre elementos (sin espacio en los bordes).
    SpaceBetween,
}

/// Alineación del eje cruzado (`align_items` de flexbox).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    /// Al inicio del eje cruzado.
    Start,
    /// Centrado.
    Center,
    /// Al final del eje cruzado.
    End,
    /// Estirado para llenar el eje cruzado.
    Stretch,
}

/// Estilo flexbox declarativo de un nodo.
///
/// Los campos `None` se traducen a los defaults de taffy en
/// [`StyleSpec::to_taffy`] (mismo criterio que
/// `engine::state::StyleSpec`): no se puede expresar "medio valor".
/// `padding`/`margin` van en px lógicos con orden `[left, top, right, bottom]`.
///
/// `scrollable` NO es un campo de `taffy::Style`: se aplica con
/// `WidgetTree::set_scrollable` (ver [`crate::apply`]).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleSpec {
    /// Ancho (`None` = auto).
    pub width: Option<Dimension>,
    /// Alto (`None` = auto).
    pub height: Option<Dimension>,
    /// Ancho mínimo.
    pub min_width: Option<Dimension>,
    /// Alto mínimo.
    pub min_height: Option<Dimension>,
    /// `flex_grow` (`None` = 0.0, default de taffy).
    pub flex_grow: Option<f32>,
    /// `flex_shrink` (`None` = 1.0, default de taffy).
    pub flex_shrink: Option<f32>,
    /// `flex_basis` (`None` = auto).
    pub flex_basis: Option<Dimension>,
    /// Dirección del contenedor (`None` = la que aporte la faceta del nodo).
    pub direction: Option<Axis>,
    /// Justificación del eje principal.
    pub justify: Option<Justify>,
    /// Alineación del eje cruzado.
    pub align_items: Option<Align>,
    /// Gap uniforme entre hijos (px lógicos; mismo valor en ambos ejes).
    pub gap: Option<f32>,
    /// Padding `[left, top, right, bottom]` en px lógicos.
    pub padding: Option<[f32; 4]>,
    /// Margin `[left, top, right, bottom]` en px lógicos.
    pub margin: Option<[f32; 4]>,
    /// ¿Contenedor scrolleable? (se aplica vía `set_scrollable`).
    pub scrollable: Option<bool>,
}

impl StyleSpec {
    /// Traduce la especificación a un `taffy::Style` completo. Los campos
    /// `None` toman el default de taffy; la dirección ausente la aporta
    /// `default_direction` (la faceta del nodo: `Column` o `Row`).
    ///
    /// Solo se invoca en el hilo que construye el árbol (ver [`crate::apply`]):
    /// el estilo resultante no viaja por el protocolo.
    ///
    /// Tipos de destino según taffy 0.15.1 (style/mod.rs:754-835):
    /// `size: Size<Dimension>`, `min_size: Size<LengthPercentageAuto>`,
    /// `gap: Size<LengthPercentage>`, `padding: Rect<LengthPercentage>`,
    /// `margin: Rect<LengthPercentageAuto>`, `flex_basis: Dimension`.
    #[must_use]
    pub fn to_taffy(&self, default_direction: Axis) -> Style {
        // Inicializador estructural (clippy field_reassign_with_default):
        // los campos incondicionales van en el literal; los OPCIONALES
        // (justify/align/gap/padding/margin) se asignan después con `if let`
        // porque `None` debe conservar el default de taffy, no escribirlo.
        let mut style = Style {
            size: TaffySize {
                width: to_taffy_dimension(self.width),
                height: to_taffy_dimension(self.height),
            },
            // min_size es `Size<LengthPercentageAuto>` (NO Size<Dimension>).
            min_size: TaffySize {
                width: to_taffy_lpa(self.min_width),
                height: to_taffy_lpa(self.min_height),
            },
            flex_grow: self.flex_grow.unwrap_or(0.0),
            flex_shrink: self.flex_shrink.unwrap_or(1.0),
            flex_basis: self
                .flex_basis
                .map_or_else(TaffyDimension::auto, |d| to_taffy_dimension(Some(d))),
            flex_direction: match self.direction.unwrap_or(default_direction) {
                Axis::Row => FlexDirection::Row,
                Axis::Column => FlexDirection::Column,
            },
            ..Style::default()
        };
        if let Some(justify) = self.justify {
            style.justify_content = match justify {
                Justify::Start => JustifyContent::FLEX_START,
                Justify::Center => JustifyContent::CENTER,
                Justify::End => JustifyContent::FLEX_END,
                Justify::SpaceBetween => JustifyContent::SPACE_BETWEEN,
            };
        }
        if let Some(align) = self.align_items {
            style.align_items = match align {
                Align::Start => AlignItems::FLEX_START,
                Align::Center => AlignItems::CENTER,
                Align::End => AlignItems::FLEX_END,
                Align::Stretch => AlignItems::STRETCH,
            };
        }
        if let Some(gap) = self.gap {
            style.gap = TaffySize {
                width: LengthPercentage::length(gap),
                height: LengthPercentage::length(gap),
            };
        }
        if let Some(padding) = self.padding {
            style.padding = taffy_padding_rect(padding);
        }
        if let Some(margin) = self.margin {
            style.margin = taffy_margin_rect(margin);
        }
        style
    }
}

/// Convierte una `[f32; 4]` `[left, top, right, bottom]` en el
/// `taffy::Rect<LengthPercentage>` del padding.
fn taffy_padding_rect(ltb: [f32; 4]) -> TaffyRect<LengthPercentage> {
    TaffyRect {
        left: LengthPercentage::length(ltb[0]),
        top: LengthPercentage::length(ltb[1]),
        right: LengthPercentage::length(ltb[2]),
        bottom: LengthPercentage::length(ltb[3]),
    }
}

/// Igual que [`taffy_padding_rect`] para el margin
/// (`taffy::Rect<LengthPercentageAuto>`).
fn taffy_margin_rect(ltb: [f32; 4]) -> TaffyRect<LengthPercentageAuto> {
    TaffyRect {
        left: LengthPercentageAuto::length(ltb[0]),
        top: LengthPercentageAuto::length(ltb[1]),
        right: LengthPercentageAuto::length(ltb[2]),
        bottom: LengthPercentageAuto::length(ltb[3]),
    }
}

/// `Option<Dimension>` del documento → `taffy::Dimension` (auto si `None`).
/// Usa los constructores probados del workspace (`engine/src/state/binding.rs`
/// para `length`/`auto`, `taffy::style_helpers::percent` para porcentajes).
fn to_taffy_dimension(dimension: Option<Dimension>) -> TaffyDimension {
    match dimension {
        None | Some(Dimension::Auto) => TaffyDimension::auto(),
        Some(Dimension::Px(px)) => TaffyDimension::length(px),
        Some(Dimension::Percent(fraction)) => percent(fraction),
    }
}

/// `Option<Dimension>` del documento → `taffy::LengthPercentageAuto` (el
/// tipo real de `min_size`/`margin` en taffy 0.15.1; mismos constructores
/// const que usa `engine/src/style.rs:284` para margins).
fn to_taffy_lpa(dimension: Option<Dimension>) -> LengthPercentageAuto {
    match dimension {
        None | Some(Dimension::Auto) => LengthPercentageAuto::auto(),
        Some(Dimension::Px(px)) => LengthPercentageAuto::length(px),
        Some(Dimension::Percent(fraction)) => LengthPercentageAuto::percent(fraction),
    }
}

/// Qué dibuja un nodo (contraparte declarativa de `engine::Paint`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PaintSpec {
    /// Contenedor invisible (participa en el layout, no pinta).
    None,
    /// Rectángulo redondeado de color sólido.
    Solid {
        /// Color RGBA sRGB `0.0..=1.0`.
        color: Rgba,
        /// Radio de las 4 esquinas (px lógicos; `None` = 0.0).
        corner_radius: Option<f32>,
    },
    /// Span de texto (el motor lo mide y emite sus glifos).
    Text {
        /// Contenido del texto.
        text: String,
        /// Tamaño de fuente (px lógicos; `None` = 14.0).
        font_size: Option<f32>,
        /// Color RGBA sRGB (`None` = blanco).
        color: Option<Rgba>,
        /// Familia (`None` = sans-serif del sistema).
        family: Option<String>,
        /// Peso CSS 100..=900 (`None` = 400 en el motor).
        weight: Option<f32>,
    },
    /// Textura estirada al rect del widget. v1: se ACEPTA en el documento
    /// pero se degrada a `Paint::None` (subida real vía `TextureStore`
    /// pendiente; ver [`PaintSpec::to_paint`]).
    Texture,
    /// Canvas de líneas. v1: igual que [`PaintSpec::Texture`], degradado a
    /// `Paint::None`.
    Canvas,
}

impl PaintSpec {
    /// Traduce la especificación a `engine::Paint`. Defaults: `font_size`
    /// 14.0, color blanco, `weight: None`. `Texture`/`Canvas` se degradan a
    /// `Paint::None` en v1: la subida real exige las APIs de
    /// `TextureStore`/`CanvasStore` del árbol (fase posterior).
    // TODO(ui-mcp v2): resolver texturas/canvas reales vía
    // `WidgetTree::textures_mut` / `WidgetTree::canvases_mut` y asociar el
    // handle en el paint; mientras tanto el documento los acepta y el
    // visor los dibuja como contenedores invisibles.
    #[must_use]
    pub fn to_paint(&self) -> engine::Paint {
        match self {
            PaintSpec::None => engine::Paint::None,
            PaintSpec::Solid { color, .. } => engine::Paint::Solid { color: *color },
            PaintSpec::Text {
                text,
                font_size,
                color,
                family,
                weight,
            } => engine::Paint::Text {
                content: text.clone(),
                font_size: font_size.unwrap_or(DEFAULT_FONT_SIZE),
                color: color.unwrap_or(DEFAULT_TEXT_COLOR),
                family: family.clone(),
                weight: *weight,
            },
            PaintSpec::Texture | PaintSpec::Canvas => engine::Paint::None,
        }
    }
}

/// Faceta semántica del nodo. NO introduce un árbol espejo en el motor:
/// solo aporta la dirección por defecto del estilo, el tipo de paint
/// esperado y el resumen del snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    /// Contenedor en columna (dirección por defecto `Axis::Column`).
    Column,
    /// Contenedor en fila (dirección por defecto `Axis::Row`).
    Row,
    /// Nodo de texto: su `paint` debe ser [`PaintSpec::Text`].
    Text,
    /// Nodo de rect: su `paint` debe ser [`PaintSpec::Solid`].
    Rect,
}

impl NodeKind {
    /// Eje principal por defecto de la faceta (`Column`→columna, `Row`→fila;
    /// las hojas de texto/rect se tratan como columna, no tienen hijos).
    #[must_use]
    pub fn default_axis(self) -> Axis {
        match self {
            NodeKind::Row => Axis::Row,
            NodeKind::Column | NodeKind::Text | NodeKind::Rect => Axis::Column,
        }
    }
}

/// Nodo del documento: clave lógica, faceta, estilo, paint y hijos.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Clave lógica única en todo el documento (la usa `Mutation` para
    /// direccionar).
    pub key: NodeKey,
    /// Faceta del nodo (columna/fila/texto/rect).
    pub kind: NodeKind,
    /// Estilo flexbox.
    pub style: StyleSpec,
    /// Qué dibuja.
    pub paint: PaintSpec,
    /// Hijos, en orden.
    #[serde(default)]
    pub children: Vec<Node>,
}

impl Node {
    /// Nodo contenedor (columna o fila) con estilo/paint por defecto.
    #[must_use]
    pub fn container(key: impl Into<NodeKey>, kind: NodeKind) -> Self {
        Self {
            key: key.into(),
            kind,
            style: StyleSpec::default(),
            paint: PaintSpec::None,
            children: Vec::new(),
        }
    }

    /// Nodo de texto (`NodeKind::Text` + [`PaintSpec::Text`]).
    #[must_use]
    pub fn text(key: impl Into<NodeKey>, text: impl Into<String>) -> Self {
        Self {
            kind: NodeKind::Text,
            paint: PaintSpec::Text {
                text: text.into(),
                font_size: None,
                color: None,
                family: None,
                weight: None,
            },
            ..Self::container(key, NodeKind::Text)
        }
    }

    /// Nodo de rect (`NodeKind::Rect` + [`PaintSpec::Solid`]).
    #[must_use]
    pub fn rect(key: impl Into<NodeKey>, color: Rgba, corner_radius: Option<f32>) -> Self {
        Self {
            kind: NodeKind::Rect,
            paint: PaintSpec::Solid {
                color,
                corner_radius,
            },
            ..Self::container(key, NodeKind::Rect)
        }
    }
}

/// Documento completo: título de la ventana, fondo y árbol raíz.
///
/// La copia autoritativa vive en el servidor MCP; el visor la recibe
/// completa en cada `load_doc` y la convierte con [`crate::apply::rebuild`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    /// Título pedido para la ventana (`None` = el que use el visor).
    #[serde(default)]
    pub title: Option<String>,
    /// Color de fondo RGBA sRGB (`None` = el `clear_color` del visor).
    #[serde(default)]
    pub background: Option<Rgba>,
    /// Raíz del árbol (SIEMPRE presente; el motor la normaliza para llenar
    /// la viewport).
    pub root: Node,
}

impl Default for Document {
    /// Documento mínimo válido: raíz columna con clave `"root"`, sin título
    /// ni fondo.
    fn default() -> Self {
        Self {
            title: None,
            background: None,
            root: Node::container("root", NodeKind::Column),
        }
    }
}

/// Error tipado de validación / mutación del documento. Implementa
/// [`std::error::Error`] y [`Display`](std::fmt::Display) con mensajes en
/// español orientados a
/// un cliente IA.
#[derive(Debug, Clone, PartialEq)]
pub enum DocError {
    /// Dos nodos del árbol comparten [`NodeKey`].
    DuplicateKey {
        /// La clave repetida.
        key: String,
    },
    /// Profundidad del árbol supera [`MAX_TREE_DEPTH`].
    DepthLimit {
        /// Profundidad alcanzada (1 = raíz).
        depth: usize,
    },
    /// Una dimensión no es finita (NaN o infinito).
    NonFiniteDimension {
        /// Campo ofensor (p. ej. `"style.width"`).
        field: String,
        /// Valor inválido.
        value: f32,
    },
    /// Una dimensión es negativa.
    NegativeDimension {
        /// Campo ofensor.
        field: String,
        /// Valor inválido.
        value: f32,
    },
    /// Un porcentaje está fuera de la fracción `0.0..=1.0`.
    PercentOutOfRange {
        /// Campo ofensor.
        field: String,
        /// Valor inválido.
        value: f32,
    },
    /// El tamaño de fuente no es finito o no es positivo.
    InvalidFontSize {
        /// Valor inválido.
        value: f32,
    },
    /// El peso CSS no es finito o está fuera de 100..=900.
    InvalidWeight {
        /// Valor inválido.
        value: f32,
    },
    /// Un color contiene componentes no finitas.
    NonFiniteColor {
        /// Campo ofensor.
        field: String,
    },
    /// La clave que direcciona la mutación no existe.
    KeyNotFound {
        /// Clave inexistente.
        key: String,
    },
    /// Índice de inserción fuera de rango (`0..=len`).
    IndexOutOfRange {
        /// Índice pedido.
        index: usize,
        /// Longitud válida de la lista de hijos.
        len: usize,
    },
    /// Intento de eliminar la raíz del documento.
    RootNotRemovable,
}

impl fmt::Display for DocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateKey { key } => write!(f, "clave duplicada en el documento: {key:?}"),
            Self::DepthLimit { depth } => write!(
                f,
                "profundidad del árbol {depth} supera el límite de {MAX_TREE_DEPTH}"
            ),
            Self::NonFiniteDimension { field, value } => {
                write!(f, "dimensión no finita en {field}: {value}")
            }
            Self::NegativeDimension { field, value } => {
                write!(f, "dimensión negativa en {field}: {value}")
            }
            Self::PercentOutOfRange { field, value } => write!(
                f,
                "porcentaje fuera de 0..=1 en {field}: {value} (la fracción va 0..1)"
            ),
            Self::InvalidFontSize { value } => {
                write!(
                    f,
                    "tamaño de fuente inválido (debe ser > 0 y finito): {value}"
                )
            }
            Self::InvalidWeight { value } => write!(
                f,
                "peso CSS inválido (debe ser finito y estar en 100..=900): {value}"
            ),
            Self::NonFiniteColor { field } => {
                write!(f, "color con componentes no finitas en {field}")
            }
            Self::KeyNotFound { key } => write!(f, "clave no encontrada en el documento: {key:?}"),
            Self::IndexOutOfRange { index, len } => {
                write!(f, "índice de inserción {index} fuera de rango (0..={len})")
            }
            Self::RootNotRemovable => write!(f, "la raíz del documento no se puede eliminar"),
        }
    }
}

impl std::error::Error for DocError {}

/// Valida un valor `f32` de dimensión: finito y no negativo.
fn check_dimension(field: &str, value: f32) -> Result<(), DocError> {
    if !value.is_finite() {
        return Err(DocError::NonFiniteDimension {
            field: field.to_string(),
            value,
        });
    }
    if value < 0.0 {
        return Err(DocError::NegativeDimension {
            field: field.to_string(),
            value,
        });
    }
    Ok(())
}

/// Valida una [`Dimension`] del documento.
fn check_dim(field: &str, dimension: Option<Dimension>) -> Result<(), DocError> {
    match dimension {
        None | Some(Dimension::Auto) => Ok(()),
        Some(Dimension::Px(px)) => check_dimension(field, px),
        Some(Dimension::Percent(fraction)) => {
            check_dimension(field, fraction)?;
            if !(0.0..=1.0).contains(&fraction) {
                return Err(DocError::PercentOutOfRange {
                    field: field.to_string(),
                    value: fraction,
                });
            }
            Ok(())
        }
    }
}

/// Valida las dimensiones y valores escalares de un [`StyleSpec`].
fn check_style(style: &StyleSpec) -> Result<(), DocError> {
    check_dim("style.width", style.width)?;
    check_dim("style.height", style.height)?;
    check_dim("style.min_width", style.min_width)?;
    check_dim("style.min_height", style.min_height)?;
    check_dim("style.flex_basis", style.flex_basis)?;
    if let Some(grow) = style.flex_grow {
        check_dimension("style.flex_grow", grow)?;
    }
    if let Some(shrink) = style.flex_shrink {
        check_dimension("style.flex_shrink", shrink)?;
    }
    if let Some(gap) = style.gap {
        check_dimension("style.gap", gap)?;
    }
    if let Some(padding) = style.padding {
        for (index, value) in padding.iter().enumerate() {
            check_dimension(&format!("style.padding[{index}]"), *value)?;
        }
    }
    if let Some(margin) = style.margin {
        for (index, value) in margin.iter().enumerate() {
            check_dimension(&format!("style.margin[{index}]"), *value)?;
        }
    }
    Ok(())
}

/// Valida las componentes de un color RGBA: todas finitas.
fn check_color(field: &str, color: Rgba) -> Result<(), DocError> {
    if color.iter().all(|component| component.is_finite()) {
        Ok(())
    } else {
        Err(DocError::NonFiniteColor {
            field: field.to_string(),
        })
    }
}

/// Valida un [`PaintSpec`].
fn check_paint(paint: &PaintSpec) -> Result<(), DocError> {
    match paint {
        PaintSpec::None | PaintSpec::Texture | PaintSpec::Canvas => Ok(()),
        PaintSpec::Solid {
            color,
            corner_radius,
        } => {
            check_color("paint.solid.color", *color)?;
            if let Some(radius) = corner_radius {
                check_dimension("paint.solid.corner_radius", *radius)?;
            }
            Ok(())
        }
        PaintSpec::Text {
            font_size,
            color,
            weight,
            ..
        } => {
            // Let-chains (edition 2024) para satisfacer collapsible_if.
            if let Some(size) = font_size
                && (!size.is_finite() || *size <= 0.0)
            {
                return Err(DocError::InvalidFontSize { value: *size });
            }
            if let Some(color) = color {
                check_color("paint.text.color", *color)?;
            }
            // Contrato del tipo: "Peso CSS 100..=900". Fuera de rango o
            // no finito se rechaza en frontera (misma política estricta
            // que font_size/percent; el motor lo pasa a parley tal cual).
            if let Some(weight) = weight
                && (!weight.is_finite() || !(100.0..=900.0).contains(weight))
            {
                return Err(DocError::InvalidWeight { value: *weight });
            }
            Ok(())
        }
    }
}

/// Valida recursivamente un subárbol: claves únicas (contra `seen`),
/// profundidad y valores numéricos.
fn validate_node(node: &Node, depth: usize, seen: &mut HashSet<String>) -> Result<(), DocError> {
    if depth > MAX_TREE_DEPTH {
        return Err(DocError::DepthLimit { depth });
    }
    if !seen.insert(node.key.clone()) {
        return Err(DocError::DuplicateKey {
            key: node.key.clone(),
        });
    }
    check_style(&node.style)?;
    check_paint(&node.paint)?;
    for child in &node.children {
        validate_node(child, depth + 1, seen)?;
    }
    Ok(())
}

impl Document {
    /// Valida el documento completo: claves únicas en todo el árbol,
    /// profundidad ≤ [`MAX_TREE_DEPTH`], dimensiones finitas y no negativas,
    /// porcentajes en `0..=1` y tamaños de fuente positivos.
    pub fn validate(&self) -> Result<(), DocError> {
        let mut seen = HashSet::new();
        validate_node(&self.root, 1, &mut seen)
    }

    /// Aplica una [`Mutation`] sobre el documento. Falla si la clave
    /// direccionada no existe o si el índice de inserción está fuera de
    /// rango; las inserciones validan el subárbol entrante ANTES de mutar
    /// (claves duplicadas, profundidad y dimensiones), así que el documento
    /// queda válido o sin cambios.
    pub fn apply_mutation(&mut self, mutation: &Mutation) -> Result<(), DocError> {
        match mutation {
            Mutation::SetText { node, text } => {
                let target = self
                    .find_node_mut(node)
                    .ok_or_else(|| DocError::KeyNotFound { key: node.clone() })?;
                target.paint = match target.paint.clone() {
                    PaintSpec::Text {
                        font_size,
                        color,
                        family,
                        weight,
                        ..
                    } => PaintSpec::Text {
                        text: text.clone(),
                        font_size,
                        color,
                        family,
                        weight,
                    },
                    // El paint previo no era texto: se crea uno con defaults.
                    _ => PaintSpec::Text {
                        text: text.clone(),
                        font_size: None,
                        color: None,
                        family: None,
                        weight: None,
                    },
                };
                Ok(())
            }
            Mutation::SetColor { node, color } => {
                check_color("mutation.set_color.color", *color)?;
                let target = self
                    .find_node_mut(node)
                    .ok_or_else(|| DocError::KeyNotFound { key: node.clone() })?;
                target.paint = match target.paint.clone() {
                    PaintSpec::Text {
                        text,
                        font_size,
                        family,
                        weight,
                        ..
                    } => PaintSpec::Text {
                        text,
                        font_size,
                        color: Some(*color),
                        family,
                        weight,
                    },
                    PaintSpec::Solid { corner_radius, .. } => PaintSpec::Solid {
                        color: *color,
                        corner_radius,
                    },
                    // Sin paint previo con color: pasa a rect sólido.
                    _ => PaintSpec::Solid {
                        color: *color,
                        corner_radius: None,
                    },
                };
                Ok(())
            }
            Mutation::SetStyle { node, style } => {
                check_style(style)?;
                let target = self
                    .find_node_mut(node)
                    .ok_or_else(|| DocError::KeyNotFound { key: node.clone() })?;
                target.style = style.clone();
                Ok(())
            }
            Mutation::Insert {
                parent,
                index,
                node,
            } => self.apply_insert(parent, *index, node),
            Mutation::Remove { node } => {
                if node == &self.root.key {
                    return Err(DocError::RootNotRemovable);
                }
                if let Some(parent) = self.find_parent_of(node) {
                    parent.children.retain(|child| child.key != *node);
                    Ok(())
                } else {
                    Err(DocError::KeyNotFound { key: node.clone() })
                }
            }
            Mutation::Clear => {
                *self = Document::default();
                Ok(())
            }
        }
    }

    /// `Insert{parent, index, node}`: valida primero (padre existe, índice
    /// en rango, subárbol entrante limpio y sin colisión de claves,
    /// profundidad OK) y DESPUÉS muta.
    fn apply_insert(
        &mut self,
        parent_key: &str,
        index: Option<usize>,
        node: &Node,
    ) -> Result<(), DocError> {
        let parent = self
            .find_node_mut(parent_key)
            .ok_or_else(|| DocError::KeyNotFound {
                key: parent_key.to_string(),
            })?;
        let len = parent.children.len();
        // Let-chain (edition 2024) para satisfacer collapsible_if.
        if let Some(index) = index
            && index > len
        {
            return Err(DocError::IndexOutOfRange { index, len });
        }

        // Validación del subárbol entrante ANTES de mutar el documento:
        // claves internas únicas, dimensiones válidas, sin colisión con las
        // claves ya presentes y profundidad total dentro del límite.
        let parent_depth = self.depth_of(parent_key).unwrap_or(1);
        let mut incoming = HashSet::new();
        validate_node(node, parent_depth + 1, &mut incoming)?;
        let mut existing = HashSet::new();
        collect_keys(&self.root, &mut existing);
        if let Some(collides) = incoming.iter().find(|key| existing.contains(*key)) {
            return Err(DocError::DuplicateKey {
                key: collides.clone(),
            });
        }

        let parent = self
            .find_node_mut(parent_key)
            .ok_or_else(|| DocError::KeyNotFound {
                key: parent_key.to_string(),
            })?;
        match index {
            Some(index) => parent.children.insert(index, node.clone()),
            None => parent.children.push(node.clone()),
        }
        Ok(())
    }

    /// Busca un nodo por clave (DFS pre-orden) y devuelve su padre.
    fn find_parent_of(&mut self, key: &str) -> Option<&mut Node> {
        find_parent_of(&mut self.root, key)
    }

    /// Busca un nodo por clave (DFS pre-orden).
    fn find_node_mut(&mut self, key: &str) -> Option<&mut Node> {
        find_node_mut(&mut self.root, key)
    }

    /// Profundidad (1 = raíz) del nodo con la clave dada.
    fn depth_of(&self, key: &str) -> Option<usize> {
        depth_of(&self.root, key, 1)
    }
}

/// Búsqueda DFS pre-orden de un nodo por clave. Lifetime anclado a `node`
/// (dos entradas por referencia ⇒ elisión insuficiente, E0106).
fn find_node_mut<'a>(node: &'a mut Node, key: &str) -> Option<&'a mut Node> {
    if node.key == key {
        return Some(node);
    }
    for child in &mut node.children {
        if let Some(found) = find_node_mut(child, key) {
            return Some(found);
        }
    }
    None
}

/// Busca el PADRE del nodo con la clave dada (la raíz no tiene padre).
/// Lifetime anclado a `node` (misma razón que [`find_node_mut`]).
fn find_parent_of<'a>(node: &'a mut Node, key: &str) -> Option<&'a mut Node> {
    for child in &mut node.children {
        if child.key == key {
            return Some(node);
        }
    }
    for child in &mut node.children {
        if let Some(found) = find_parent_of(child, key) {
            return Some(found);
        }
    }
    None
}

/// Profundidad del nodo con la clave dada (`None` si no existe).
fn depth_of(node: &Node, key: &str, depth: usize) -> Option<usize> {
    if node.key == key {
        return Some(depth);
    }
    for child in &node.children {
        if let Some(found) = depth_of(child, key, depth + 1) {
            return Some(found);
        }
    }
    None
}

/// Recolecta todas las claves del subárbol en `keys`.
fn collect_keys(node: &Node, keys: &mut HashSet<String>) {
    keys.insert(node.key.clone());
    for child in &node.children {
        collect_keys(child, keys);
    }
}

/// Mutación puntual sobre el documento autoritativo. El servidor la aplica
/// con [`Document::apply_mutation`] y reenvía el documento completo al
/// visor (v1 sin patches incrementales).
///
/// Formato wire: enum internamente etiquetada —
/// `{"type":"set_text","node":"title","text":"nuevo"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Mutation {
    /// Cambia el texto del nodo (conservando font_size/color/familia/peso
    /// si el paint ya era texto).
    SetText {
        /// Clave del nodo destino.
        node: NodeKey,
        /// Nuevo texto.
        text: String,
    },
    /// Cambia el color del nodo: en texto fija el tinte, en rect el color;
    /// si el paint no tenía color, pasa a [`PaintSpec::Solid`].
    SetColor {
        /// Clave del nodo destino.
        node: NodeKey,
        /// Nuevo color RGBA sRGB.
        color: Rgba,
    },
    /// Reemplaza el [`StyleSpec`] completo del nodo.
    SetStyle {
        /// Clave del nodo destino.
        node: NodeKey,
        /// Nuevo estilo.
        style: StyleSpec,
    },
    /// Inserta un subárbol como hijo de `parent` en `index` (`None` = al
    /// final). Falla si la clave del subárbol colisiona con alguna clave
    /// existente o el subárbol es inválido.
    Insert {
        /// Clave del padre.
        parent: NodeKey,
        /// Posición de inserción (`None` = al final).
        index: Option<usize>,
        /// Subárbol a insertar.
        node: Node,
    },
    /// Elimina el nodo con esa clave (y su subárbol). La raíz no es
    /// eliminable ([`DocError::RootNotRemovable`]).
    Remove {
        /// Clave del nodo a eliminar.
        node: NodeKey,
    },
    /// Vacía el documento: vuelve a `Document::default()` (raíz columna
    /// `"root"` sin hijos).
    Clear,
}

// -------------------------------------------------------------------------
// Tests inline: round-trip serde, validación y mutaciones.
// -------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Documento de muestra: root columna con fila, texto y rect.
    fn sample_document() -> Document {
        let mut root = Node::container("root", NodeKind::Column);
        root.style.padding = Some([16.0, 16.0, 16.0, 16.0]);
        let mut header = Node::container("header", NodeKind::Row);
        header.style.height = Some(Dimension::Px(48.0));
        header.children.push(Node::text("title", "Panel MCP"));
        header
            .children
            .push(Node::rect("badge", [1.0, 0.2, 0.2, 1.0], Some(6.0)));
        root.children.push(header);
        Document {
            title: Some("Demo".to_string()),
            background: Some([0.08, 0.08, 0.12, 1.0]),
            root,
        }
    }

    #[test]
    fn document_round_trips_through_serde() {
        let doc = sample_document();
        let json = serde_json::to_string(&doc).expect("serializa Document");
        let back: Document = serde_json::from_str(&json).expect("deserializa Document");
        assert_eq!(back, doc);
        assert!(back.validate().is_ok());
    }

    #[test]
    fn mutation_round_trips_through_serde() {
        let mutations = [
            Mutation::SetText {
                node: "title".to_string(),
                text: "nuevo".to_string(),
            },
            Mutation::SetColor {
                node: "badge".to_string(),
                color: [0.0, 1.0, 0.0, 1.0],
            },
            Mutation::SetStyle {
                node: "header".to_string(),
                style: StyleSpec {
                    direction: Some(Axis::Column),
                    ..StyleSpec::default()
                },
            },
            Mutation::Insert {
                parent: "root".to_string(),
                index: Some(0),
                node: Node::container("extra", NodeKind::Column),
            },
            Mutation::Remove {
                node: "badge".to_string(),
            },
            Mutation::Clear,
        ];
        for mutation in mutations {
            let json = serde_json::to_string(&mutation).expect("serializa Mutation");
            let back: Mutation = serde_json::from_str(&json).expect("deserializa Mutation");
            assert_eq!(back, mutation);
        }
    }

    #[test]
    fn serde_defaults_fill_optional_style_fields() {
        // Solo con kind/key/paint: el resto son defaults (serde(default)).
        let json = r#"{
            "root": {
                "key": "root", "kind": "Column",
                "style": {}, "paint": "None", "children": []
            },
            "title": null, "background": null
        }"#;
        let doc: Document = serde_json::from_str(json).expect("documento mínimo");
        assert_eq!(doc, Document::default());
    }

    #[test]
    fn validate_rejects_duplicate_keys() {
        let mut doc = sample_document();
        doc.root
            .children
            .push(Node::text("title", "clave repetida"));
        assert_eq!(
            doc.validate(),
            Err(DocError::DuplicateKey {
                key: "title".to_string()
            })
        );
    }

    #[test]
    fn validate_rejects_depth_over_limit() {
        let mut deepest = Node::container("leaf", NodeKind::Column);
        for level in 0..MAX_TREE_DEPTH {
            let mut wrapper = Node::container(format!("wrap{level}"), NodeKind::Column);
            wrapper.children.push(deepest);
            deepest = wrapper;
        }
        let doc = Document {
            title: None,
            background: None,
            root: deepest,
        };
        assert!(
            matches!(doc.validate(), Err(DocError::DepthLimit { depth }) if depth == MAX_TREE_DEPTH + 1)
        );
    }

    #[test]
    fn validate_rejects_nan_and_negative_dimensions() {
        let mut doc = sample_document();
        doc.root.style.width = Some(Dimension::Px(f32::NAN));
        assert!(matches!(
            doc.validate(),
            Err(DocError::NonFiniteDimension { .. })
        ));
        doc.root.style.width = Some(Dimension::Px(-1.0));
        assert!(matches!(
            doc.validate(),
            Err(DocError::NegativeDimension { .. })
        ));
        doc.root.style.width = Some(Dimension::Percent(1.5));
        assert!(matches!(
            doc.validate(),
            Err(DocError::PercentOutOfRange { .. })
        ));
    }

    #[test]
    fn apply_mutation_set_text_and_color() {
        let mut doc = sample_document();
        doc.apply_mutation(&Mutation::SetText {
            node: "title".to_string(),
            text: "otro".to_string(),
        })
        .expect("set_text");
        let PaintSpec::Text { text, .. } = doc.find_node_mut("title").expect("title").paint.clone()
        else {
            panic!("title debe seguir siendo texto");
        };
        assert_eq!(text, "otro");

        doc.apply_mutation(&Mutation::SetColor {
            node: "badge".to_string(),
            color: [0.0, 1.0, 0.0, 1.0],
        })
        .expect("set_color");
        let PaintSpec::Solid { color, .. } =
            doc.find_node_mut("badge").expect("badge").paint.clone()
        else {
            panic!("badge debe seguir siendo solid");
        };
        assert_eq!(color, [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn apply_mutation_insert_and_remove() {
        let mut doc = sample_document();
        doc.apply_mutation(&Mutation::Insert {
            parent: "root".to_string(),
            index: Some(0),
            node: Node::text("first", "primero"),
        })
        .expect("insert con índice");
        assert_eq!(doc.root.children[0].key, "first");

        doc.apply_mutation(&Mutation::Remove {
            node: "badge".to_string(),
        })
        .expect("remove");
        assert!(doc.find_node_mut("badge").is_none());
        assert!(doc.validate().is_ok());
    }

    #[test]
    fn apply_mutation_errors() {
        let mut doc = sample_document();
        assert_eq!(
            doc.apply_mutation(&Mutation::SetText {
                node: "nope".to_string(),
                text: "x".to_string(),
            }),
            Err(DocError::KeyNotFound {
                key: "nope".to_string()
            })
        );
        assert_eq!(
            doc.apply_mutation(&Mutation::Insert {
                parent: "header".to_string(),
                index: Some(9),
                node: Node::container("extra", NodeKind::Column),
            }),
            Err(DocError::IndexOutOfRange { index: 9, len: 2 })
        );
        assert_eq!(
            doc.apply_mutation(&Mutation::Remove {
                node: "root".to_string(),
            }),
            Err(DocError::RootNotRemovable)
        );
        // Insert con clave duplicada: el documento NO cambia.
        let before = doc.clone();
        assert_eq!(
            doc.apply_mutation(&Mutation::Insert {
                parent: "root".to_string(),
                index: None,
                node: Node::text("title", "duplicada"),
            }),
            Err(DocError::DuplicateKey {
                key: "title".to_string()
            })
        );
        assert_eq!(doc, before);
    }

    #[test]
    fn apply_mutation_clear_resets_to_default() {
        let mut doc = sample_document();
        doc.apply_mutation(&Mutation::Clear).expect("clear");
        assert_eq!(doc, Document::default());
        assert!(doc.validate().is_ok());
    }

    #[test]
    fn style_spec_to_taffy_maps_fields_and_defaults() {
        // Inicializador estructural (clippy field_reassign_with_default).
        let style = StyleSpec {
            width: Some(Dimension::Px(120.0)),
            height: Some(Dimension::Percent(0.5)),
            min_width: Some(Dimension::Px(40.0)),
            flex_grow: Some(2.0),
            direction: Some(Axis::Row),
            justify: Some(Justify::SpaceBetween),
            align_items: Some(Align::Center),
            gap: Some(8.0),
            padding: Some([1.0, 2.0, 3.0, 4.0]),
            margin: Some([5.0, 6.0, 7.0, 8.0]),
            ..StyleSpec::default()
        };
        let taffy_style = style.to_taffy(Axis::Column);
        assert_eq!(taffy_style.size.width, TaffyDimension::length(120.0));
        assert_eq!(taffy_style.size.height, percent(0.5));
        // min_size es Size<LengthPercentageAuto> en taffy 0.15.1 (B2).
        assert_eq!(
            taffy_style.min_size.width,
            LengthPercentageAuto::length(40.0)
        );
        assert!(
            taffy_style.min_size.height.is_auto(),
            "min_height ausente = auto"
        );
        assert_eq!(taffy_style.flex_grow, 2.0);
        // shrink ausente = default de taffy (1.0)
        assert_eq!(taffy_style.flex_shrink, 1.0);
        assert_eq!(taffy_style.flex_direction, FlexDirection::Row);
        assert_eq!(taffy_style.justify_content, JustifyContent::SPACE_BETWEEN);
        assert_eq!(taffy_style.align_items, AlignItems::CENTER);
        assert_eq!(taffy_style.gap.width, LengthPercentage::length(8.0));
        assert_eq!(taffy_style.padding.left, LengthPercentage::length(1.0));
        assert_eq!(taffy_style.margin.bottom, LengthPercentageAuto::length(8.0));

        // Sin direction: gana el eje por defecto de la faceta.
        let taffy_default = StyleSpec::default().to_taffy(Axis::Row);
        assert_eq!(taffy_default.flex_direction, FlexDirection::Row);
        assert_eq!(
            taffy_default.size.width,
            TaffyDimension::auto(),
            "campos ausentes = defaults de taffy"
        );
    }

    #[test]
    fn paint_spec_to_paint_applies_defaults_and_degrades_texture_canvas() {
        let text = PaintSpec::Text {
            text: "hola".to_string(),
            font_size: None,
            color: None,
            family: None,
            weight: Some(700.0),
        };
        let engine::Paint::Text {
            content,
            font_size,
            color,
            family,
            weight,
        } = text.to_paint()
        else {
            panic!("Text → Paint::Text");
        };
        assert_eq!(content, "hola");
        assert_eq!(font_size, DEFAULT_FONT_SIZE);
        assert_eq!(color, DEFAULT_TEXT_COLOR);
        assert_eq!(family, None);
        assert_eq!(weight, Some(700.0));

        let solid = PaintSpec::Solid {
            color: [0.1, 0.2, 0.3, 1.0],
            corner_radius: None,
        };
        let engine::Paint::Solid { color } = solid.to_paint() else {
            panic!("Solid → Paint::Solid");
        };
        assert_eq!(color, [0.1, 0.2, 0.3, 1.0]);

        assert_eq!(PaintSpec::None.to_paint(), engine::Paint::None);
        // v1: textura/canvas se degradan a invisible (sin API de almacén).
        assert_eq!(PaintSpec::Texture.to_paint(), engine::Paint::None);
        assert_eq!(PaintSpec::Canvas.to_paint(), engine::Paint::None);
    }
}
