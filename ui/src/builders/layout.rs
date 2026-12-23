//! Operaciones de layout compartidas por los builders.
//!
//! Cada operación escribe **un solo campo** de [`Style`] (o los cuatro lados de
//! un [`Rect`] cuando el método es un atajo de "todos los lados"). La macro
//! interna [`impl_layout_methods`] genera los métodos inherentes encadenables
//! (`fn x(mut self, ..) -> Self`) sobre cualquier tipo que exponga
//! `fn style_mut(&mut self) -> &mut Style`.
//!
//! No es un DSL de composición ni se exporta: los métodos son inherentes del
//! tipo que invoca la macro ([`crate::builders::container::ContainerConfig`]).
//!
//! # Precedencia
//!
//! No hay precedencia implícita: cada llamada pisa solo lo que toca. El último
//! setter del mismo campo gana.

use engine::taffy::{
    AlignContent, AlignItems, Dimension, FlexDirection, FlexWrap, JustifyContent, LengthPercentage,
    LengthPercentageAuto, Position, Rect, Size, Style,
};

use super::units::{Extent, Length, LengthAuto};

/// Rect uniforme de `LengthPercentage` (padding, border).
fn length_rect(value: Length) -> Rect<LengthPercentage> {
    Rect {
        left: value.into(),
        top: value.into(),
        right: value.into(),
        bottom: value.into(),
    }
}

/// Rect uniforme de `LengthPercentageAuto` (margin, inset).
fn auto_rect(value: LengthAuto) -> Rect<LengthPercentageAuto> {
    Rect {
        left: value.into(),
        top: value.into(),
        right: value.into(),
        bottom: value.into(),
    }
}

/// Escribe el borde uniforme (cuatro lados) de `style.border`.
pub(crate) fn set_uniform_border(style: &mut Style, width: f32) {
    style.border = Rect {
        left: LengthPercentage::length(width),
        top: LengthPercentage::length(width),
        right: LengthPercentage::length(width),
        bottom: LengthPercentage::length(width),
    };
}

pub(crate) fn set_width(style: &mut Style, value: Extent) {
    style.size.width = value.into();
}

pub(crate) fn set_height(style: &mut Style, value: Extent) {
    style.size.height = value.into();
}

pub(crate) fn set_size(style: &mut Style, width: Extent, height: Extent) {
    style.size = Size {
        width: width.into(),
        height: height.into(),
    };
}

pub(crate) fn set_min_width(style: &mut Style, value: Extent) {
    style.min_size.width = value.into();
}

pub(crate) fn set_min_height(style: &mut Style, value: Extent) {
    style.min_size.height = value.into();
}

pub(crate) fn set_max_width(style: &mut Style, value: Extent) {
    style.max_size.width = value.into();
}

pub(crate) fn set_max_height(style: &mut Style, value: Extent) {
    style.max_size.height = value.into();
}

pub(crate) fn set_fill(style: &mut Style) {
    style.size = Size {
        width: Dimension::percent(1.0),
        height: Dimension::percent(1.0),
    };
}

pub(crate) fn set_fill_width(style: &mut Style) {
    style.size.width = Dimension::percent(1.0);
}

pub(crate) fn set_fill_height(style: &mut Style) {
    style.size.height = Dimension::percent(1.0);
}

pub(crate) fn set_aspect_ratio(style: &mut Style, value: f32) {
    style.aspect_ratio = Some(value);
}

pub(crate) fn set_padding(style: &mut Style, value: Length) {
    style.padding = length_rect(value);
}

pub(crate) fn set_padding_x(style: &mut Style, value: Length) {
    style.padding.left = value.into();
    style.padding.right = value.into();
}

pub(crate) fn set_padding_y(style: &mut Style, value: Length) {
    style.padding.top = value.into();
    style.padding.bottom = value.into();
}

pub(crate) fn set_padding_top(style: &mut Style, value: Length) {
    style.padding.top = value.into();
}

pub(crate) fn set_padding_right(style: &mut Style, value: Length) {
    style.padding.right = value.into();
}

pub(crate) fn set_padding_bottom(style: &mut Style, value: Length) {
    style.padding.bottom = value.into();
}

pub(crate) fn set_padding_left(style: &mut Style, value: Length) {
    style.padding.left = value.into();
}

pub(crate) fn set_margin(style: &mut Style, value: LengthAuto) {
    style.margin = auto_rect(value);
}

pub(crate) fn set_margin_x(style: &mut Style, value: LengthAuto) {
    style.margin.left = value.into();
    style.margin.right = value.into();
}

pub(crate) fn set_margin_y(style: &mut Style, value: LengthAuto) {
    style.margin.top = value.into();
    style.margin.bottom = value.into();
}

pub(crate) fn set_margin_top(style: &mut Style, value: LengthAuto) {
    style.margin.top = value.into();
}

pub(crate) fn set_margin_right(style: &mut Style, value: LengthAuto) {
    style.margin.right = value.into();
}

pub(crate) fn set_margin_bottom(style: &mut Style, value: LengthAuto) {
    style.margin.bottom = value.into();
}

pub(crate) fn set_margin_left(style: &mut Style, value: LengthAuto) {
    style.margin.left = value.into();
}

pub(crate) fn set_gap(style: &mut Style, value: Length) {
    style.gap = Size {
        width: value.into(),
        height: value.into(),
    };
}

pub(crate) fn set_row_gap(style: &mut Style, value: Length) {
    style.gap.height = value.into();
}

pub(crate) fn set_column_gap(style: &mut Style, value: Length) {
    style.gap.width = value.into();
}

pub(crate) fn set_direction(style: &mut Style, value: FlexDirection) {
    style.flex_direction = value;
}

pub(crate) fn set_grow(style: &mut Style, value: f32) {
    style.flex_grow = value;
}

pub(crate) fn set_shrink(style: &mut Style, value: f32) {
    style.flex_shrink = value;
}

pub(crate) fn set_basis(style: &mut Style, value: Extent) {
    style.flex_basis = value.into();
}

pub(crate) fn set_wrap(style: &mut Style, value: FlexWrap) {
    style.flex_wrap = value;
}

pub(crate) fn set_align_items(style: &mut Style, value: AlignItems) {
    style.align_items = value;
}

pub(crate) fn set_align_self(style: &mut Style, value: AlignItems) {
    style.align_self = Some(value);
}

pub(crate) fn set_align_content(style: &mut Style, value: AlignContent) {
    style.align_content = value;
}

pub(crate) fn set_justify_content(style: &mut Style, value: JustifyContent) {
    style.justify_content = value;
}

pub(crate) fn set_position(style: &mut Style, value: Position) {
    style.position = value;
}

pub(crate) fn set_inset(style: &mut Style, value: LengthAuto) {
    style.inset = auto_rect(value);
}

pub(crate) fn set_top(style: &mut Style, value: LengthAuto) {
    style.inset.top = value.into();
}

pub(crate) fn set_right(style: &mut Style, value: LengthAuto) {
    style.inset.right = value.into();
}

pub(crate) fn set_bottom(style: &mut Style, value: LengthAuto) {
    style.inset.bottom = value.into();
}

pub(crate) fn set_left(style: &mut Style, value: LengthAuto) {
    style.inset.left = value.into();
}

/// Genera los métodos inherentes encadenables de layout.
///
/// Uso interno: se invoca dentro de un `impl T` donde `T` expone
/// `fn style_mut(&mut self) -> &mut Style`. La macro no se exporta fuera del
/// crate.
macro_rules! impl_layout_methods {
    () => {
        /// Ancho del nodo.
        pub fn width(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_width(self.style_mut(), value.into());
            self
        }

        /// Alto del nodo.
        pub fn height(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_height(self.style_mut(), value.into());
            self
        }

        /// Ancho y alto a la vez.
        pub fn size(
            mut self,
            width: impl Into<$crate::builders::units::Extent>,
            height: impl Into<$crate::builders::units::Extent>,
        ) -> Self {
            $crate::builders::layout::set_size(self.style_mut(), width.into(), height.into());
            self
        }

        /// Ancho mínimo.
        pub fn min_width(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_min_width(self.style_mut(), value.into());
            self
        }

        /// Alto mínimo.
        pub fn min_height(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_min_height(self.style_mut(), value.into());
            self
        }

        /// Ancho máximo.
        pub fn max_width(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_max_width(self.style_mut(), value.into());
            self
        }

        /// Alto máximo.
        pub fn max_height(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_max_height(self.style_mut(), value.into());
            self
        }

        /// Ancho y alto al 100 % del contenedor. NO toca `flex_grow`.
        pub fn fill(mut self) -> Self {
            $crate::builders::layout::set_fill(self.style_mut());
            self
        }

        /// Ancho al 100 % (el alto queda como estaba).
        pub fn fill_width(mut self) -> Self {
            $crate::builders::layout::set_fill_width(self.style_mut());
            self
        }

        /// Alto al 100 % (el ancho queda como estaba).
        pub fn fill_height(mut self) -> Self {
            $crate::builders::layout::set_fill_height(self.style_mut());
            self
        }

        /// Relación de aspecto (`width / height`).
        pub fn aspect_ratio(mut self, value: f32) -> Self {
            $crate::builders::layout::set_aspect_ratio(self.style_mut(), value);
            self
        }

        /// Padding uniforme (cuatro lados).
        pub fn padding(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding(self.style_mut(), value.into());
            self
        }

        /// Padding horizontal (izquierda + derecha).
        pub fn padding_x(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding_x(self.style_mut(), value.into());
            self
        }

        /// Padding vertical (arriba + abajo).
        pub fn padding_y(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding_y(self.style_mut(), value.into());
            self
        }

        /// Padding superior.
        pub fn padding_top(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding_top(self.style_mut(), value.into());
            self
        }

        /// Padding derecho.
        pub fn padding_right(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding_right(self.style_mut(), value.into());
            self
        }

        /// Padding inferior.
        pub fn padding_bottom(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding_bottom(self.style_mut(), value.into());
            self
        }

        /// Padding izquierdo.
        pub fn padding_left(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_padding_left(self.style_mut(), value.into());
            self
        }

        /// Margin uniforme (cuatro lados; admite `auto()`).
        pub fn margin(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_margin(self.style_mut(), value.into());
            self
        }

        /// Margin horizontal (izquierda + derecha).
        pub fn margin_x(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_margin_x(self.style_mut(), value.into());
            self
        }

        /// Margin vertical (arriba + abajo).
        pub fn margin_y(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_margin_y(self.style_mut(), value.into());
            self
        }

        /// Margin superior.
        pub fn margin_top(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_margin_top(self.style_mut(), value.into());
            self
        }

        /// Margin derecho.
        pub fn margin_right(
            mut self,
            value: impl Into<$crate::builders::units::LengthAuto>,
        ) -> Self {
            $crate::builders::layout::set_margin_right(self.style_mut(), value.into());
            self
        }

        /// Margin inferior.
        pub fn margin_bottom(
            mut self,
            value: impl Into<$crate::builders::units::LengthAuto>,
        ) -> Self {
            $crate::builders::layout::set_margin_bottom(self.style_mut(), value.into());
            self
        }

        /// Margin izquierdo.
        pub fn margin_left(
            mut self,
            value: impl Into<$crate::builders::units::LengthAuto>,
        ) -> Self {
            $crate::builders::layout::set_margin_left(self.style_mut(), value.into());
            self
        }

        /// Gap en ambos ejes.
        pub fn gap(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_gap(self.style_mut(), value.into());
            self
        }

        /// Gap entre filas (eje vertical).
        pub fn row_gap(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_row_gap(self.style_mut(), value.into());
            self
        }

        /// Gap entre columnas (eje horizontal).
        pub fn column_gap(mut self, value: impl Into<$crate::builders::units::Length>) -> Self {
            $crate::builders::layout::set_column_gap(self.style_mut(), value.into());
            self
        }

        /// Dirección del flexbox.
        pub fn direction(mut self, value: FlexDirection) -> Self {
            $crate::builders::layout::set_direction(self.style_mut(), value);
            self
        }

        /// `flex-grow`.
        pub fn grow(mut self, value: f32) -> Self {
            $crate::builders::layout::set_grow(self.style_mut(), value);
            self
        }

        /// `flex-shrink`.
        pub fn shrink(mut self, value: f32) -> Self {
            $crate::builders::layout::set_shrink(self.style_mut(), value);
            self
        }

        /// `flex-basis`.
        pub fn basis(mut self, value: impl Into<$crate::builders::units::Extent>) -> Self {
            $crate::builders::layout::set_basis(self.style_mut(), value.into());
            self
        }

        /// `flex-wrap`.
        pub fn wrap(mut self, value: ::engine::taffy::FlexWrap) -> Self {
            $crate::builders::layout::set_wrap(self.style_mut(), value);
            self
        }

        /// Alineación de los hijos en el eje cruzado.
        pub fn align_items(mut self, value: ::engine::taffy::AlignItems) -> Self {
            $crate::builders::layout::set_align_items(self.style_mut(), value);
            self
        }

        /// Auto-alineación de ESTE nodo (escribe `Some(value)`).
        pub fn align_self(mut self, value: ::engine::taffy::AlignItems) -> Self {
            $crate::builders::layout::set_align_self(self.style_mut(), value);
            self
        }

        /// Distribución de las líneas del flexbox.
        pub fn align_content(mut self, value: ::engine::taffy::AlignContent) -> Self {
            $crate::builders::layout::set_align_content(self.style_mut(), value);
            self
        }

        /// Alineación de los hijos en el eje principal.
        pub fn justify_content(mut self, value: ::engine::taffy::JustifyContent) -> Self {
            $crate::builders::layout::set_justify_content(self.style_mut(), value);
            self
        }

        /// Atajo: `align_items = center`.
        pub fn align_center(self) -> Self {
            self.align_items(::engine::taffy::AlignItems::CENTER)
        }

        /// Atajo: `justify_content = center`.
        pub fn justify_center(self) -> Self {
            self.justify_content(::engine::taffy::JustifyContent::CENTER)
        }

        /// Atajo: `justify_content = space-between`.
        pub fn justify_between(self) -> Self {
            self.justify_content(::engine::taffy::JustifyContent::SPACE_BETWEEN)
        }

        /// Atajo: centrado en ambos ejes (align + justify).
        pub fn center(self) -> Self {
            self.align_center().justify_center()
        }

        /// Posicionamiento relativo (flujo normal).
        pub fn relative(mut self) -> Self {
            $crate::builders::layout::set_position(
                self.style_mut(),
                ::engine::taffy::Position::Relative,
            );
            self
        }

        /// Posicionamiento absoluto: containing block = padre directo.
        pub fn absolute(mut self) -> Self {
            $crate::builders::layout::set_position(
                self.style_mut(),
                ::engine::taffy::Position::Absolute,
            );
            self
        }

        /// Posicionamiento fijo: containing block = raíz.
        pub fn fixed(mut self) -> Self {
            $crate::builders::layout::set_position(
                self.style_mut(),
                ::engine::taffy::Position::Fixed,
            );
            self
        }

        /// Inset superior.
        pub fn top(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_top(self.style_mut(), value.into());
            self
        }

        /// Inset derecho.
        pub fn right(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_right(self.style_mut(), value.into());
            self
        }

        /// Inset inferior.
        pub fn bottom(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_bottom(self.style_mut(), value.into());
            self
        }

        /// Inset izquierdo.
        pub fn left(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_left(self.style_mut(), value.into());
            self
        }

        /// Inset uniforme (los cuatro lados).
        pub fn inset(mut self, value: impl Into<$crate::builders::units::LengthAuto>) -> Self {
            $crate::builders::layout::set_inset(self.style_mut(), value.into());
            self
        }
    };
}

pub(crate) use impl_layout_methods;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builders::units::{auto, percent};

    struct Probe {
        style: Style,
    }

    #[allow(dead_code)]
    impl Probe {
        fn new() -> Self {
            Self {
                style: Style::default(),
            }
        }

        fn style_mut(&mut self) -> &mut Style {
            &mut self.style
        }

        impl_layout_methods!();
    }

    #[test]
    fn builders_2b_layout_dimensions_match_taffy_style() {
        let style = Probe::new()
            .width(10.0)
            .height(percent(50.0))
            .min_width(1.0)
            .min_height(percent(10.0))
            .max_width(100.0)
            .max_height(auto())
            .aspect_ratio(1.5)
            .style;

        assert_eq!(style.size.width, Dimension::length(10.0));
        assert_eq!(style.size.height, Dimension::percent(0.5));
        assert_eq!(style.min_size.width, LengthPercentageAuto::length(1.0));
        assert_eq!(style.min_size.height, LengthPercentageAuto::percent(0.1));
        assert_eq!(style.max_size.width, LengthPercentageAuto::length(100.0));
        assert_eq!(style.max_size.height, LengthPercentageAuto::auto());
        assert_eq!(style.aspect_ratio, Some(1.5));
    }

    #[test]
    fn builders_2b_layout_size_sets_both_axes() {
        let style = Probe::new().size(20.0, percent(25.0)).style;
        assert_eq!(style.size.width, Dimension::length(20.0));
        assert_eq!(style.size.height, Dimension::percent(0.25));
    }

    #[test]
    fn builders_2b_layout_fill_does_not_touch_flex_grow() {
        let style = Probe::new().grow(0.0).fill().style;
        assert_eq!(style.size.width, Dimension::percent(1.0));
        assert_eq!(style.size.height, Dimension::percent(1.0));
        assert_eq!(style.flex_grow, 0.0, "fill NO toca flex_grow");

        let style = Probe::new().fill_width().style;
        assert_eq!(style.size.width, Dimension::percent(1.0));
        assert_eq!(style.size.height, Dimension::auto());

        let style = Probe::new().fill_height().style;
        assert_eq!(style.size.width, Dimension::auto());
        assert_eq!(style.size.height, Dimension::percent(1.0));
    }

    #[test]
    fn builders_2b_layout_padding_variants() {
        let style = Probe::new().padding(1.0).style;
        assert_eq!(style.padding, length_rect(Length::from(1.0)));

        let style = Probe::new()
            .padding(1.0)
            .padding_x(2.0)
            .padding_y(percent(10.0))
            .style;
        // x/y se aplican DESPUÉS del uniforme, como en un builder secuencial.
        assert_eq!(style.padding.left, LengthPercentage::length(2.0));
        assert_eq!(style.padding.right, LengthPercentage::length(2.0));
        assert_eq!(style.padding.top, LengthPercentage::percent(0.1));
        assert_eq!(style.padding.bottom, LengthPercentage::percent(0.1));

        let style = Probe::new()
            .padding_top(3.0)
            .padding_right(4.0)
            .padding_bottom(5.0)
            .padding_left(6.0)
            .style;
        assert_eq!(
            style.padding,
            Rect {
                left: LengthPercentage::length(6.0),
                right: LengthPercentage::length(4.0),
                top: LengthPercentage::length(3.0),
                bottom: LengthPercentage::length(5.0),
            }
        );
    }

    #[test]
    fn builders_2b_layout_margin_variants_accept_auto() {
        let style = Probe::new()
            .margin(auto())
            .margin_x(2.0)
            .margin_y(percent(5.0))
            .style;
        assert_eq!(style.margin.left, LengthPercentageAuto::length(2.0));
        assert_eq!(style.margin.right, LengthPercentageAuto::length(2.0));
        assert_eq!(style.margin.top, LengthPercentageAuto::percent(0.05));
        assert_eq!(style.margin.bottom, LengthPercentageAuto::percent(0.05));

        let style = Probe::new()
            .margin_top(1.0)
            .margin_right(auto())
            .margin_bottom(3.0)
            .margin_left(4.0)
            .style;
        assert_eq!(
            style.margin,
            Rect {
                left: LengthPercentageAuto::length(4.0),
                right: LengthPercentageAuto::auto(),
                top: LengthPercentageAuto::length(1.0),
                bottom: LengthPercentageAuto::length(3.0),
            }
        );
    }

    #[test]
    fn builders_2b_layout_gap_variants() {
        let style = Probe::new().gap(4.0).style;
        assert_eq!(
            style.gap,
            Size {
                width: LengthPercentage::length(4.0),
                height: LengthPercentage::length(4.0),
            }
        );

        let style = Probe::new().row_gap(1.0).column_gap(percent(2.0)).style;
        assert_eq!(style.gap.width, LengthPercentage::percent(0.02));
        assert_eq!(style.gap.height, LengthPercentage::length(1.0));
    }

    #[test]
    fn builders_2b_layout_flex_group_matches_taffy() {
        let style = Probe::new()
            .direction(FlexDirection::Column)
            .grow(1.0)
            .shrink(0.5)
            .basis(percent(25.0))
            .wrap(FlexWrap::Wrap)
            .align_items(AlignItems::CENTER)
            .align_self(AlignItems::START)
            .align_content(AlignContent::STRETCH)
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .style;

        let expected = Style {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            flex_shrink: 0.5,
            flex_basis: Dimension::percent(0.25),
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::CENTER,
            align_self: Some(AlignItems::START),
            align_content: AlignContent::STRETCH,
            justify_content: JustifyContent::SPACE_BETWEEN,
            ..Style::default()
        };
        assert_eq!(style, expected);
    }

    #[test]
    fn builders_2b_layout_shortcuts_only_write_their_fields() {
        let style = Probe::new().align_center().style;
        assert_eq!(style.align_items, AlignItems::CENTER);
        assert_eq!(style.justify_content, JustifyContent::default());

        let style = Probe::new().justify_center().style;
        assert_eq!(style.justify_content, JustifyContent::CENTER);
        assert_eq!(style.align_items, AlignItems::default());

        let style = Probe::new().justify_between().style;
        assert_eq!(style.justify_content, JustifyContent::SPACE_BETWEEN);

        let style = Probe::new().center().style;
        assert_eq!(style.align_items, AlignItems::CENTER);
        assert_eq!(style.justify_content, JustifyContent::CENTER);
    }

    #[test]
    fn builders_2b_layout_position_and_inset() {
        assert_eq!(Probe::new().relative().style.position, Position::Relative);
        assert_eq!(Probe::new().absolute().style.position, Position::Absolute);
        assert_eq!(Probe::new().fixed().style.position, Position::Fixed);

        let style = Probe::new()
            .top(1.0)
            .right(percent(10.0))
            .bottom(auto())
            .left(4.0)
            .style;
        assert_eq!(
            style.inset,
            Rect {
                left: LengthPercentageAuto::length(4.0),
                right: LengthPercentageAuto::percent(0.1),
                top: LengthPercentageAuto::length(1.0),
                bottom: LengthPercentageAuto::auto(),
            }
        );

        let style = Probe::new().inset(2.0).style;
        assert_eq!(
            style.inset,
            Rect {
                left: LengthPercentageAuto::length(2.0),
                right: LengthPercentageAuto::length(2.0),
                top: LengthPercentageAuto::length(2.0),
                bottom: LengthPercentageAuto::length(2.0),
            }
        );
    }

    #[test]
    fn builders_2b_layout_matches_hand_built_style() {
        let style = Probe::new()
            .width(10.0)
            .padding(2.0)
            .gap(1.0)
            .grow(1.0)
            .style;
        let expected = Style {
            size: Size {
                width: Dimension::length(10.0),
                height: Dimension::auto(),
            },
            padding: Rect {
                left: LengthPercentage::length(2.0),
                right: LengthPercentage::length(2.0),
                top: LengthPercentage::length(2.0),
                bottom: LengthPercentage::length(2.0),
            },
            gap: Size {
                width: LengthPercentage::length(1.0),
                height: LengthPercentage::length(1.0),
            },
            flex_grow: 1.0,
            ..Style::default()
        };
        assert_eq!(style, expected);
    }
}
