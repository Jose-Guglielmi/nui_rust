//! Style helpers (Fase 15): alineación de 9 posiciones + padding/margin
//! chainable sobre [`taffy::Style`].
//!
//! # [`Alignment`] — 9 posiciones, automática respecto a la dirección
//!
//! [`Alignment`] describe dónde cae el CONTENIDO de un contenedor flexible
//! usando nombres visuales (arriba/centro/abajo × izquierda/centro/derecha).
//! Los dos componentes del nombre se reparten entre los dos ejes del flexbox:
//!
//! * **Vertical** (`Top`/`Center`/`Bottom` del nombre) → eje **cross**
//!   ([`Style::align_items`]).
//! * **Horizontal** (`Start`/`Center`/`End` del nombre) → eje **main**
//!   ([`Style::justify_content`]).
//!
//! El reparto es INDEPENDIENTE de la dirección del contenedor: el caller
//! nunca dice "main" ni "cross", solo dónde quiere el contenido y
//! [`StyleHelpers::align`] lo traduce. Así, en un `Row` el eje main es
//! horizontal y `Alignment::TopStart` apila el contenido arriba-izquierda;
//! en un `Column` el eje main pasa a ser vertical y el MISMO
//! `Alignment::TopStart` apila arriba-izquierda también (ahora el "Start"
//! horizontal viaja por el cross). [`Alignment::Center`] centra en ambos
//! ejes siempre.
//!
//! En direcciones REVERSAS (`RowReverse`/`ColumnReverse`) el eje main se
//! recorre al revés, así que [`StyleHelpers::align`] intercambia los
//! keywords flex-relative (`FlexStart`↔`FlexEnd`) de la componente main
//! para conservar la posición VISUAL del nombre: `Alignment::TopEnd` cae
//! arriba-derecha visual en `RowReverse` igual que en `Row` (el "end"
//! visual derecho), y en `ColumnReverse` los `Top*` siguen arriba y los
//! `Bottom*` abajo.
//!
//! Tabla de mapeo completa (identica en `Row` y en `Column`; `FlexStart`/
//! `FlexEnd` son los keywords CSS flex-relative, que en direcciones no
//! reversas equivalen a start/end del eje):
//!
//! | [`Alignment`]   | main → [`Style::justify_content`] | cross → [`Style::align_items`] |
//! |-----------------|-----------------------------------|--------------------------------|
//! | `TopStart`      | `FlexStart`                       | `FlexStart`                    |
//! | `TopCenter`     | `Center`                          | `FlexStart`                    |
//! | `TopEnd`        | `FlexEnd`                         | `FlexStart`                    |
//! | `CenterStart`   | `FlexStart`                       | `Center`                       |
//! | `Center`        | `Center`                          | `Center`                       |
//! | `CenterEnd`     | `FlexEnd`                         | `Center`                       |
//! | `BottomStart`   | `FlexStart`                       | `FlexEnd`                      |
//! | `BottomCenter`  | `Center`                          | `FlexEnd`                      |
//! | `BottomEnd`     | `FlexEnd`                         | `FlexEnd`                      |
//!
//! # [`StyleHelpers`] — estilo chainable
//!
//! ```no_run
//! use engine::style::{Alignment, StyleHelpers};
//! use engine::taffy::prelude::*;
//!
//! // Contenedor centrado con padding uniforme:
//! let style = Style { flex_direction: FlexDirection::Row, ..Style::default() }
//!     .align(Alignment::Center)
//!     .pad_all(16.0);
//! ```
//!
//! Los métodos `pad_*` y `margin_*` editan SOLO el lado que nombran sobre el
//! padding/margin ACTUAL del estilo: `pad_right` no pisa un `padding.left`
//! ya fijado. Todas las medidas son **px lógicos** (`f32`), la convención
//! del motor (ver [`crate::tree`]).

use crate::taffy::{
    AlignContent, AlignContentKeyword, AlignItems, AlignItemsKeyword, FlexDirection,
    JustifyContent, LengthPercentage, LengthPercentageAuto, Style,
};

/// Alineación de 9 posiciones para el CONTENIDO de un contenedor flexible.
///
/// Automática respecto a la dirección: `Top`/`Center`/`Bottom` (la "fila"
/// del nombre, visual-vertical) se aplican al eje cross y `Start`/`Center`/
/// `End` (la "columna" del nombre, main-axis) al eje main, por lo que
/// [`Alignment::Center`] centra en ambos ejes y [`Alignment::TopStart`]
/// apila al inicio en `Row` o en `Column` sin que el caller conozca la
/// dirección. Ver la tabla de mapeo completa en la documentación del
/// [módulo](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    /// Contenido arriba-izquierda (cross start + main start).
    TopStart,
    /// Contenido arriba-centrado horizontalmente (cross start + main center).
    TopCenter,
    /// Contenido arriba-derecha (cross start + main end).
    TopEnd,
    /// Contenido centrado verticalmente, a la izquierda (cross center + main start).
    CenterStart,
    /// Contenido centrado en AMBOS ejes.
    Center,
    /// Contenido centrado verticalmente, a la derecha (cross center + main end).
    CenterEnd,
    /// Contenido abajo-izquierda (cross end + main start).
    BottomStart,
    /// Contenido abajo-centrado horizontalmente (cross end + main center).
    BottomCenter,
    /// Contenido abajo-derecha (cross end + main end).
    BottomEnd,
}

impl Alignment {
    /// Componente MAIN-axis de la alineación (el horizontal del nombre):
    /// el valor exacto de [`Style::justify_content`] que la representa.
    #[must_use]
    pub fn justify_content(self) -> JustifyContent {
        match self {
            Alignment::TopStart | Alignment::CenterStart | Alignment::BottomStart => {
                JustifyContent::FLEX_START
            }
            Alignment::TopCenter | Alignment::Center | Alignment::BottomCenter => {
                JustifyContent::CENTER
            }
            Alignment::TopEnd | Alignment::CenterEnd | Alignment::BottomEnd => {
                JustifyContent::FLEX_END
            }
        }
    }

    /// Componente CROSS-axis de la alineación (el vertical del nombre):
    /// el valor exacto de [`Style::align_items`] que la representa.
    #[must_use]
    pub fn align_items(self) -> AlignItems {
        match self {
            Alignment::TopStart | Alignment::TopCenter | Alignment::TopEnd => {
                AlignItems::FLEX_START
            }
            Alignment::CenterStart | Alignment::Center | Alignment::CenterEnd => AlignItems::CENTER,
            Alignment::BottomStart | Alignment::BottomCenter | Alignment::BottomEnd => {
                AlignItems::FLEX_END
            }
        }
    }
}

/// Helpers chainable sobre [`taffy::Style`]: alineación de 9 posiciones y
/// padding/margin por lado, todos en px lógicos.
///
/// Uso típico al construir el árbol:
///
/// ```rust
/// use engine::{Alignment, StyleHelpers, taffy};
/// use engine::taffy::prelude::*;
///
/// // Contenedor Column centrado con padding uniforme:
/// let style = taffy::Style { flex_direction: FlexDirection::Column, ..Default::default() }
///     .align(Alignment::Center)
///     .pad_all(16.0);
/// assert_eq!(style.padding.left, length(16.0));
/// assert_eq!(style.align_items, taffy::AlignItems::CENTER);
/// assert_eq!(style.justify_content, taffy::JustifyContent::CENTER);
/// ```
pub trait StyleHelpers: Sized {
    /// Alinea el CONTENIDO del contenedor según las 9 posiciones de forma
    /// INDEPENDIENTE de la dirección: la componente vertical del nombre
    /// siempre controla la posición vertical visual y la horizontal la
    /// horizontal, porque [`Self::align`] consulta el `flex_direction` del
    /// estilo y reparte las componentes entre el eje main
    /// ([`Style::justify_content`]) y el cross ([`Style::align_items`])
    /// según esa dirección. En `Row`/`RowReverse` el main es horizontal; en
    /// `Column`/`ColumnReverse` es vertical (ver la tabla de mapeo en la
    /// [documentación del módulo](self)). En direcciones reversas los
    /// keywords `FlexStart`/`FlexEnd` del main se intercambian para
    /// conservar la posición visual del nombre.
    fn align(self, a: Alignment) -> Self;

    /// Azúcar de `align(Alignment::Center)`: centra el contenido en ambos
    /// ejes.
    fn center(self) -> Self;

    /// Padding uniforme de `px` en los 4 lados (pisa el padding anterior).
    fn pad_all(self, px: f32) -> Self;

    /// Padding horizontal: `left` + `right` (no toca top/bottom).
    fn pad_x(self, px: f32) -> Self;

    /// Padding vertical: `top` + `bottom` (no toca left/right).
    fn pad_y(self, px: f32) -> Self;

    /// Padding del lado izquierdo (conserva los otros 3).
    fn pad_left(self, px: f32) -> Self;

    /// Padding del lado superior (conserva los otros 3).
    fn pad_top(self, px: f32) -> Self;

    /// Padding del lado derecho (conserva los otros 3).
    fn pad_right(self, px: f32) -> Self;

    /// Padding del lado inferior (conserva los otros 3).
    fn pad_bottom(self, px: f32) -> Self;

    /// Margin uniforme de `px` en los 4 lados (pisa el margin anterior).
    /// Nunca produce `auto`: siempre longitud fija.
    fn margin_all(self, px: f32) -> Self;

    /// Margin horizontal: `left` + `right` (no toca top/bottom).
    fn margin_x(self, px: f32) -> Self;

    /// Margin vertical: `top` + `bottom` (no toca left/right).
    fn margin_y(self, px: f32) -> Self;

    /// Margin del lado izquierdo (conserva los otros 3).
    fn margin_left(self, px: f32) -> Self;

    /// Margin del lado superior (conserva los otros 3).
    fn margin_top(self, px: f32) -> Self;

    /// Margin del lado derecho (conserva los otros 3).
    fn margin_right(self, px: f32) -> Self;

    /// Margin del lado inferior (conserva los otros 3).
    fn margin_bottom(self, px: f32) -> Self;
}

impl StyleHelpers for Style {
    fn align(self, a: Alignment) -> Self {
        // El eje main/cross de flexbox DEPENDE de flex_direction, así que
        // el reparto de las componentes del nombre también: en Row el main
        // es horizontal (justify = "columna" del nombre, items = "fila") y
        // en Column es vertical (justify = "fila", items = "columna"). En
        // las direcciones reversas el main se recorre al revés, por lo que
        // los keywords flex-relative del main se intercambian para que la
        // posición VISUAL del nombre no cambie.
        let (justify_content, align_items) = match self.flex_direction {
            FlexDirection::Row => (a.justify_content(), a.align_items()),
            FlexDirection::RowReverse => (swap_content(a.justify_content()), a.align_items()),
            FlexDirection::Column => (
                items_to_content(a.align_items()),
                content_to_items(a.justify_content()),
            ),
            FlexDirection::ColumnReverse => (
                swap_content(items_to_content(a.align_items())),
                content_to_items(a.justify_content()),
            ),
        };
        Self {
            justify_content,
            align_items,
            ..self
        }
    }

    fn center(self) -> Self {
        self.align(Alignment::Center)
    }

    fn pad_all(mut self, px: f32) -> Self {
        self.padding.left = LengthPercentage::length(px);
        self.padding.right = LengthPercentage::length(px);
        self.padding.top = LengthPercentage::length(px);
        self.padding.bottom = LengthPercentage::length(px);
        self
    }

    fn pad_x(mut self, px: f32) -> Self {
        self.padding.left = LengthPercentage::length(px);
        self.padding.right = LengthPercentage::length(px);
        self
    }

    fn pad_y(mut self, px: f32) -> Self {
        self.padding.top = LengthPercentage::length(px);
        self.padding.bottom = LengthPercentage::length(px);
        self
    }

    fn pad_left(mut self, px: f32) -> Self {
        self.padding.left = LengthPercentage::length(px);
        self
    }

    fn pad_top(mut self, px: f32) -> Self {
        self.padding.top = LengthPercentage::length(px);
        self
    }

    fn pad_right(mut self, px: f32) -> Self {
        self.padding.right = LengthPercentage::length(px);
        self
    }

    fn pad_bottom(mut self, px: f32) -> Self {
        self.padding.bottom = LengthPercentage::length(px);
        self
    }

    fn margin_all(mut self, px: f32) -> Self {
        self.margin.left = LengthPercentageAuto::length(px);
        self.margin.right = LengthPercentageAuto::length(px);
        self.margin.top = LengthPercentageAuto::length(px);
        self.margin.bottom = LengthPercentageAuto::length(px);
        self
    }

    fn margin_x(mut self, px: f32) -> Self {
        self.margin.left = LengthPercentageAuto::length(px);
        self.margin.right = LengthPercentageAuto::length(px);
        self
    }

    fn margin_y(mut self, px: f32) -> Self {
        self.margin.top = LengthPercentageAuto::length(px);
        self.margin.bottom = LengthPercentageAuto::length(px);
        self
    }

    fn margin_left(mut self, px: f32) -> Self {
        self.margin.left = LengthPercentageAuto::length(px);
        self
    }

    fn margin_top(mut self, px: f32) -> Self {
        self.margin.top = LengthPercentageAuto::length(px);
        self
    }

    fn margin_right(mut self, px: f32) -> Self {
        self.margin.right = LengthPercentageAuto::length(px);
        self
    }

    fn margin_bottom(mut self, px: f32) -> Self {
        self.margin.bottom = LengthPercentageAuto::length(px);
        self
    }
}

/// Intercambia los keywords flex-relative de la componente MAIN para las
/// direcciones reversas: `FlexStart`↔`FlexEnd` (y `Start`↔`End`).
/// `Center`, `Stretch` y los `Space*` son simétricos respecto a la
/// dirección y pasan intactos.
fn swap_content(c: JustifyContent) -> JustifyContent {
    match c.keyword {
        AlignContentKeyword::FlexStart => AlignContent::FLEX_END.with_safety(c.safety),
        AlignContentKeyword::FlexEnd => AlignContent::FLEX_START.with_safety(c.safety),
        AlignContentKeyword::Start => AlignContent::END.with_safety(c.safety),
        AlignContentKeyword::End => AlignContent::START.with_safety(c.safety),
        _ => c,
    }
}

/// Convierte un valor de eje CONTENT ([`JustifyContent`]) a su equivalente
/// de eje ITEMS ([`AlignItems`]): comparten los keywords de posición
/// (flex-start/flex-end/center/start/end/stretch), y los `Space*` — que no
/// existen para items — degradan a `Stretch`.
fn content_to_items(c: JustifyContent) -> AlignItems {
    let keyword = match c.keyword {
        AlignContentKeyword::FlexStart => AlignItemsKeyword::FlexStart,
        AlignContentKeyword::FlexEnd => AlignItemsKeyword::FlexEnd,
        AlignContentKeyword::Center => AlignItemsKeyword::Center,
        AlignContentKeyword::Start => AlignItemsKeyword::Start,
        AlignContentKeyword::End => AlignItemsKeyword::End,
        AlignContentKeyword::Stretch | AlignContentKeyword::Normal => AlignItemsKeyword::Stretch,
        _ => AlignItemsKeyword::Stretch,
    };
    AlignItems {
        keyword,
        safety: c.safety,
    }
}

/// Convierte un valor de eje ITEMS ([`AlignItems`]) a su equivalente de eje
/// CONTENT ([`JustifyContent`]): conversión espejo de [`content_to_items`]
/// (los keywords sin equivalente content — `Baseline` y `Self*` — degradan
/// a `Stretch`).
fn items_to_content(a: AlignItems) -> JustifyContent {
    let keyword = match a.keyword {
        AlignItemsKeyword::FlexStart => AlignContentKeyword::FlexStart,
        AlignItemsKeyword::FlexEnd => AlignContentKeyword::FlexEnd,
        AlignItemsKeyword::Center => AlignContentKeyword::Center,
        AlignItemsKeyword::Start => AlignContentKeyword::Start,
        AlignItemsKeyword::End => AlignContentKeyword::End,
        _ => AlignContentKeyword::Stretch,
    };
    AlignContent {
        keyword,
        safety: a.safety,
    }
}

#[cfg(test)]
mod tests {
    use super::{Alignment, StyleHelpers};
    use crate::taffy::prelude::{Size, length, percent, zero};
    use crate::taffy::{AlignItems, FlexDirection, JustifyContent, Rect, Style};
    use crate::tree::{Paint, WidgetId, WidgetTree};

    /// Viewport como `Size<f32>` (azúcar para los tests).
    fn viewport(width: f32, height: f32) -> Size<f32> {
        Size { width, height }
    }

    /// Raíz que llena la viewport (el motor normaliza el estilo raíz) y un
    /// contenedor hijo al 100%×100% con la dirección y helpers dados.
    fn centered_fixture(
        direction: FlexDirection,
        style: Style,
    ) -> (WidgetTree, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let container = tree.create_widget(
            Some(root),
            Style {
                flex_direction: direction,
                size: Size {
                    width: percent(1.0),
                    height: percent(1.0),
                },
                ..style
            },
            Paint::None,
        );
        (tree, root, container)
    }

    /// Hijo de tamaño fijo `w×h` px.
    fn fixed(w: f32, h: f32) -> Style {
        Style {
            size: Size {
                width: length(w),
                height: length(h),
            },
            ..Style::default()
        }
    }

    /// (x, y) del layout final de un widget.
    fn pos_of(tree: &WidgetTree, id: WidgetId) -> (f32, f32) {
        let layout = tree.layout(id).expect("layout computado");
        (layout.location.x, layout.location.y)
    }

    fn assert_close(actual: f32, expected: f32, ctx: &str) {
        assert!(
            (actual - expected).abs() <= 0.5,
            "{ctx}: esperado {expected}, obtenido {actual}"
        );
    }

    // ------------------------------------------------------------------
    // (a) Las 9 alineaciones se reparten main/cross según la DIRECCIÓN:
    //     en Row el main es horizontal y en Column vertical, de modo que
    //     la posición visual del nombre es la misma en ambas.
    // ------------------------------------------------------------------
    #[test]
    fn alignment_maps_main_and_cross_for_row_and_column() {
        // (alignment, justify esperado en Row, items en Row, justify en Column, items en Column).
        // En Column el main pasa a ser vertical: justify toma la componente
        // "fila" del nombre y items la "columna".
        let cases = [
            (
                Alignment::TopStart,
                JustifyContent::FLEX_START,
                AlignItems::FLEX_START,
                JustifyContent::FLEX_START,
                AlignItems::FLEX_START,
            ),
            (
                Alignment::TopCenter,
                JustifyContent::CENTER,
                AlignItems::FLEX_START,
                JustifyContent::FLEX_START,
                AlignItems::CENTER,
            ),
            (
                Alignment::TopEnd,
                JustifyContent::FLEX_END,
                AlignItems::FLEX_START,
                JustifyContent::FLEX_START,
                AlignItems::FLEX_END,
            ),
            (
                Alignment::CenterStart,
                JustifyContent::FLEX_START,
                AlignItems::CENTER,
                JustifyContent::CENTER,
                AlignItems::FLEX_START,
            ),
            (
                Alignment::Center,
                JustifyContent::CENTER,
                AlignItems::CENTER,
                JustifyContent::CENTER,
                AlignItems::CENTER,
            ),
            (
                Alignment::CenterEnd,
                JustifyContent::FLEX_END,
                AlignItems::CENTER,
                JustifyContent::CENTER,
                AlignItems::FLEX_END,
            ),
            (
                Alignment::BottomStart,
                JustifyContent::FLEX_START,
                AlignItems::FLEX_END,
                JustifyContent::FLEX_END,
                AlignItems::FLEX_START,
            ),
            (
                Alignment::BottomCenter,
                JustifyContent::CENTER,
                AlignItems::FLEX_END,
                JustifyContent::FLEX_END,
                AlignItems::CENTER,
            ),
            (
                Alignment::BottomEnd,
                JustifyContent::FLEX_END,
                AlignItems::FLEX_END,
                JustifyContent::FLEX_END,
                AlignItems::FLEX_END,
            ),
        ];
        for (alignment, row_main, row_cross, col_main, col_cross) in cases {
            let row = Style {
                flex_direction: FlexDirection::Row,
                ..Style::default()
            }
            .align(alignment);
            assert_eq!(row.justify_content, row_main, "{alignment:?} main (Row)");
            assert_eq!(row.align_items, row_cross, "{alignment:?} cross (Row)");

            let column = Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            }
            .align(alignment);
            assert_eq!(
                column.justify_content, col_main,
                "{alignment:?} main (Column)"
            );
            assert_eq!(
                column.align_items, col_cross,
                "{alignment:?} cross (Column)"
            );
        }
    }

    // ------------------------------------------------------------------
    // (b) pad_*/margin_* editan SOLO sus lados.
    // ------------------------------------------------------------------
    #[test]
    fn pad_helpers_set_only_their_sides() {
        // Padding: partir de left ya fijado; pad_right no lo pisa.
        let base = Style::default().pad_left(4.0);
        let right = base.clone().pad_right(8.0);
        assert_eq!(
            right.padding.left,
            length(4.0),
            "pad_right conserva pad_left"
        );
        assert_eq!(right.padding.right, length(8.0));
        assert_eq!(right.padding.top, zero(), "pad_right no toca top");
        assert_eq!(right.padding.bottom, zero(), "pad_right no toca bottom");

        // pad_x pisa left+right pero no top/bottom.
        let x = base.clone().pad_x(6.0);
        assert_eq!(x.padding.left, length(6.0));
        assert_eq!(x.padding.right, length(6.0));
        assert_eq!(x.padding.top, zero(), "pad_x no toca top");
        assert_eq!(x.padding.bottom, zero(), "pad_x no toca bottom");

        // pad_all pisa los 4.
        let all = base.clone().pad_all(10.0);
        assert_eq!(
            all.padding,
            Rect {
                left: length(10.0),
                right: length(10.0),
                top: length(10.0),
                bottom: length(10.0)
            }
        );

        // Margins: mismo criterio de conservación por lado.
        let mbase = Style::default().margin_left(4.0);
        let mright = mbase.clone().margin_right(8.0);
        assert_eq!(
            mright.margin.left,
            length(4.0),
            "margin_right conserva margin_left"
        );
        assert_eq!(mright.margin.right, length(8.0));
        assert_eq!(mright.margin.top, length(0.0), "margin_right no toca top");
        assert_eq!(
            mright.margin.bottom,
            length(0.0),
            "margin_right no toca bottom"
        );

        let mx = mbase.clone().margin_x(6.0);
        assert_eq!(mx.margin.left, length(6.0));
        assert_eq!(mx.margin.right, length(6.0));
        assert_eq!(mx.margin.top, length(0.0), "margin_x no toca top");
        assert_eq!(mx.margin.bottom, length(0.0), "margin_x no toca bottom");

        let mall = mbase.clone().margin_all(10.0);
        assert_eq!(
            mall.margin,
            Rect {
                left: length(10.0),
                right: length(10.0),
                top: length(10.0),
                bottom: length(10.0)
            }
        );

        // margin_all NUNCA produce auto: es longitud fija.
        assert_eq!(mall.margin.top, length(10.0));
    }

    // ------------------------------------------------------------------
    // (c) .center() posiciona al hijo en el medio exacto.
    // ------------------------------------------------------------------
    #[test]
    fn center_layout_positions_child_in_middle() {
        let (mut tree, root, container) =
            centered_fixture(FlexDirection::Column, Style::default().center());
        let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);

        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));

        let (x, y) = pos_of(&tree, child);
        assert_close(x, (400.0 - 100.0) / 2.0, "center: x del hijo");
        assert_close(y, (300.0 - 50.0) / 2.0, "center: y del hijo");
    }

    // ------------------------------------------------------------------
    // (d) Start/End/Top/Bottom colocan al hijo en los bordes.
    // ------------------------------------------------------------------
    #[test]
    fn alignment_start_and_end_positions_extremes() {
        // CenterStart (Column): main vertical centro, cross horizontal start.
        // La dirección se fija ANTES de .align() para que el reparto
        // main/cross se calcule ya sabiendo que es Column.
        let (mut tree, root, container) = centered_fixture(
            FlexDirection::Column,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            }
            .align(Alignment::CenterStart),
        );
        let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);
        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
        let (x, y) = pos_of(&tree, child);
        assert_close(x, 0.0, "CenterStart: x al borde izquierdo");
        assert_close(y, (300.0 - 50.0) / 2.0, "CenterStart: y centrado");

        // CenterEnd (Column): main vertical centro, cross horizontal end.
        let (mut tree, root, container) = centered_fixture(
            FlexDirection::Column,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            }
            .align(Alignment::CenterEnd),
        );
        let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);
        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
        let (x, y) = pos_of(&tree, child);
        assert_close(x, 400.0 - 100.0, "CenterEnd: x al borde derecho");
        assert_close(y, (300.0 - 50.0) / 2.0, "CenterEnd: y centrado");

        // TopStart (Row): main horizontal start, cross vertical start.
        let (mut tree, root, container) = centered_fixture(
            FlexDirection::Row,
            Style {
                flex_direction: FlexDirection::Row,
                ..Style::default()
            }
            .align(Alignment::TopStart),
        );
        let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);
        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
        let (x, y) = pos_of(&tree, child);
        assert_close(x, 0.0, "TopStart: x al inicio del main (Row)");
        assert_close(y, 0.0, "TopStart: y al inicio del cross");

        // BottomEnd (Row): main horizontal end, cross vertical end.
        let (mut tree, root, container) = centered_fixture(
            FlexDirection::Row,
            Style {
                flex_direction: FlexDirection::Row,
                ..Style::default()
            }
            .align(Alignment::BottomEnd),
        );
        let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);
        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
        let (x, y) = pos_of(&tree, child);
        assert_close(x, 400.0 - 100.0, "BottomEnd: x al final del main (Row)");
        assert_close(y, 300.0 - 50.0, "BottomEnd: y al final del cross");
    }

    // ------------------------------------------------------------------
    // (d2) La posición VISUAL del hijo es idéntica en Row y en Column
    //      para las 9 alineaciones (el bug original: en Column quedaban
    //      invertidas). Coordenadas calculadas a mano para el fixture
    //      centered_fixture de 400×300 con hijo fijo de 100×50:
    //
    //      | Alignment    | x               | y               |
    //      |--------------|-----------------|-----------------|
    //      | TopStart     | 0               | 0               |
    //      | TopCenter    | (400-100)/2=150 | 0               |
    //      | TopEnd       | 400-100=300     | 0               |
    //      | CenterStart  | 0               | (300-50)/2=125  |
    //      | Center       | 150             | 125             |
    //      | CenterEnd    | 300             | 125             |
    //      | BottomStart  | 0               | 300-50=250      |
    //      | BottomCenter | 150             | 250             |
    //      | BottomEnd    | 300             | 250             |
    // ------------------------------------------------------------------
    #[test]
    fn alignment_visual_position_is_direction_independent() {
        let cases: [(Alignment, f32, f32); 9] = [
            (Alignment::TopStart, 0.0, 0.0),
            (Alignment::TopCenter, 150.0, 0.0),
            (Alignment::TopEnd, 300.0, 0.0),
            (Alignment::CenterStart, 0.0, 125.0),
            (Alignment::Center, 150.0, 125.0),
            (Alignment::CenterEnd, 300.0, 125.0),
            (Alignment::BottomStart, 0.0, 250.0),
            (Alignment::BottomCenter, 150.0, 250.0),
            (Alignment::BottomEnd, 300.0, 250.0),
        ];
        for direction in [FlexDirection::Row, FlexDirection::Column] {
            for (alignment, expected_x, expected_y) in cases {
                let (mut tree, root, container) = centered_fixture(
                    direction,
                    Style {
                        flex_direction: direction,
                        ..Style::default()
                    }
                    .align(alignment),
                );
                let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);
                assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
                let (x, y) = pos_of(&tree, child);
                assert_close(
                    x,
                    expected_x,
                    &format!("{alignment:?} ({direction:?}): x del hijo"),
                );
                assert_close(
                    y,
                    expected_y,
                    &format!("{alignment:?} ({direction:?}): y del hijo"),
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // (e) Padding y margin desplazan el layout como se espera.
    // ------------------------------------------------------------------
    #[test]
    fn padding_and_margin_shift_layout() {
        // Contenedor con pad_all(20): el hijo cae en (20, 20).
        let (mut tree, root, container) =
            centered_fixture(FlexDirection::Column, Style::default().pad_all(20.0));
        let child = tree.create_widget(Some(container), fixed(100.0, 50.0), Paint::None);
        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
        let (x, y) = pos_of(&tree, child);
        assert_close(x, 20.0, "pad_all(20): x del hijo");
        assert_close(y, 20.0, "pad_all(20): y del hijo");

        // Hijo con margin_left(30) + margin_top(10) en contenedor start:
        // el hijo cae en (30, 10) desde el origen del content box.
        let (mut tree, root, container) = centered_fixture(FlexDirection::Column, Style::default());
        let child = tree.create_widget(
            Some(container),
            fixed(100.0, 50.0).margin_left(30.0).margin_top(10.0),
            Paint::None,
        );
        assert!(tree.compute_layout(root, viewport(400.0, 300.0)));
        let (x, y) = pos_of(&tree, child);
        assert_close(x, 30.0, "margin_left(30): x del hijo");
        assert_close(y, 10.0, "margin_top(10): y del hijo");
    }

    // ------------------------------------------------------------------
    // (f) Chain: pad_all(4).pad_y(8) → top/bottom 8, left/right 4.
    // ------------------------------------------------------------------
    #[test]
    fn pad_helpers_chain_without_overwriting_other_sides() {
        let style = Style::default().pad_all(4.0).pad_y(8.0);
        assert_eq!(
            style.padding.top,
            length(8.0),
            "pad_y pisa el top de pad_all"
        );
        assert_eq!(
            style.padding.bottom,
            length(8.0),
            "pad_y pisa el bottom de pad_all"
        );
        assert_eq!(
            style.padding.left,
            length(4.0),
            "pad_y conserva el left de pad_all"
        );
        assert_eq!(
            style.padding.right,
            length(4.0),
            "pad_y conserva el right de pad_all"
        );
    }
}
