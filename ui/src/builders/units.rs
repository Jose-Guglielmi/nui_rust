//! Unidades **lógicas** de los builders.
//!
//! Estas unidades NO son píxeles físicos: todo el layout del engine trabaja en
//! px lógicos con origen arriba-izquierda y la conversión a físico ocurre solo
//! al empaquetar la escena (`engine/src/tree.rs:19-22`). Por eso los valores
//! absolutos se documentan como *lógicos*.
//!
//! # Porcentajes
//!
//! [`percent`] toma el valor en tanto por ciento: `percent(50.0)` significa
//! 50 %. Internamente taffy normaliza a una fracción `0..1`, así que la
//! conversión divide por `100.0`. **No se limita a 100 %**:
//! `percent(150.0)` produce la fracción `1.5` tal cual.
//!
//! # Sin saneamiento
//!
//! Estas unidades no sanean nada: `NaN`, infinitos y negativos se propagan sin
//! tocar a taffy. El engine solo sanea `Style.border` en `set_style`
//! (`engine/src/tree.rs:2777-2780`) y los colores (`engine/src/geometry.rs:13-27`);
//! el resto queda bajo responsabilidad del llamador.
//!
//! # Tipos
//!
//! - [`Length`] — espaciado **sin** `Auto` (padding, gap). Acepta absoluto
//!   lógico o porcentaje.
//! - [`LengthAuto`] — espaciado **con** `Auto` (margin, inset).
//! - [`Extent`] — dimensiones (`width`/`height`/`min`/`max`/`basis`): absoluto,
//!   porcentaje o `Auto`.
//!
//! Que [`Length`] NO acepte `Auto` es intencional y se verifica con un doctest
//! `compile_fail` en [`crate::builders::container::ContainerConfig`].
//!
//! Además de `From<f32>` (la conversión canónica), los tres tipos aceptan
//! `From<f64>` para que los literales sin sufijo (`12.0`, que Rust infiere
//! como `f64` en parámetros `impl Into<...>`) funcionen de forma natural. El
//! valor se convierte a `f32` en la frontera; no hay saneamiento adicional.
//!
//! # Colisión con el prelude de taffy
//!
//! `ui` NO reexporta `percent`/`auto` de taffy. Si en el mismo módulo se
//! importa `engine::taffy::prelude::*`, hay que importar estas funciones de
//! forma explícita para evitar ambigüedad:
//!
//! ```
//! use ui::builders::units::{auto, percent};
//!
//! let _ = (auto(), percent(50.0));
//! ```

use engine::taffy::style_helpers;
use engine::taffy::{Dimension, LengthPercentage, LengthPercentageAuto};

/// Porcentaje lógico. Construir con [`percent`]; `percent(50.0)` = 50 %.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Percent(f32);

impl Percent {
    /// Valor tal como se pidió, en tanto por ciento (`50.0` = 50 %).
    #[must_use]
    pub fn value(self) -> f32 {
        self.0
    }

    /// Fracción normalizada `0..1` que espera taffy (`0.5` para 50 %). Sin
    /// clamp: `150.0` produce `1.5`.
    #[must_use]
    pub fn fraction(self) -> f32 {
        percent_fraction(self)
    }
}

/// Única conversión interna de [`Percent`] a la fracción `0..1` de taffy.
///
/// La usan [`Length`], [`LengthAuto`] y [`Extent`] para que el factor de
/// escala viva en un solo sitio.
fn percent_fraction(percent: Percent) -> f32 {
    percent.0 / 100.0
}

/// `auto` para las unidades que lo admiten ([`LengthAuto`], [`Extent`]).
///
/// Es un tipo (no solo una función) para poder implementar `From` y mantener
/// el tipado diferenciado de [`Length`], que nunca lo acepta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Auto;

/// Construye un [`Percent`]: `percent(50.0)` = 50 % (fracción `0.5`).
#[must_use]
pub fn percent(value: f32) -> Percent {
    Percent(value)
}

/// Construye [`Auto`] (solo válido donde el tipo de destino lo admita).
#[must_use]
pub fn auto() -> Auto {
    Auto
}

/// Espaciado sin `Auto` (padding, gap): absoluto lógico o porcentaje.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// Longitud absoluta en px lógicos.
    Absolute(f32),
    /// Porcentaje relativo al contenedor.
    Percent(Percent),
}

impl Length {
    /// Valor absoluto o porcentaje original (sin normalizar).
    #[must_use]
    pub fn value(self) -> f32 {
        match self {
            Self::Absolute(value) => value,
            Self::Percent(percent) => percent.value(),
        }
    }

    /// Convierte a la representación de taffy.
    #[must_use]
    pub(crate) fn into_taffy(self) -> LengthPercentage {
        match self {
            Self::Absolute(value) => LengthPercentage::length(value),
            Self::Percent(percent) => lp_percent(percent_fraction(percent)),
        }
    }
}

impl From<f32> for Length {
    fn from(value: f32) -> Self {
        Self::Absolute(value)
    }
}

impl From<f64> for Length {
    fn from(value: f64) -> Self {
        Self::Absolute(value as f32)
    }
}

impl From<Percent> for Length {
    fn from(value: Percent) -> Self {
        Self::Percent(value)
    }
}

/// Espaciado con `Auto` (margin, inset): absoluto lógico, porcentaje o `auto`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LengthAuto {
    /// Longitud absoluta en px lógicos.
    Absolute(f32),
    /// Porcentaje relativo al contenedor.
    Percent(Percent),
    /// `auto` (ausente: lo resuelve el layout).
    Auto,
}

impl LengthAuto {
    /// Valor absoluto o porcentaje original (sin normalizar).
    #[must_use]
    pub fn value(self) -> f32 {
        match self {
            Self::Absolute(value) => value,
            Self::Percent(percent) => percent.value(),
            Self::Auto => 0.0,
        }
    }

    /// Convierte a la representación de taffy.
    #[must_use]
    pub(crate) fn into_taffy(self) -> LengthPercentageAuto {
        match self {
            Self::Absolute(value) => LengthPercentageAuto::length(value),
            Self::Percent(percent) => LengthPercentageAuto::percent(percent_fraction(percent)),
            Self::Auto => LengthPercentageAuto::auto(),
        }
    }
}

impl From<f32> for LengthAuto {
    fn from(value: f32) -> Self {
        Self::Absolute(value)
    }
}

impl From<f64> for LengthAuto {
    fn from(value: f64) -> Self {
        Self::Absolute(value as f32)
    }
}

impl From<Percent> for LengthAuto {
    fn from(value: Percent) -> Self {
        Self::Percent(value)
    }
}

impl From<Auto> for LengthAuto {
    fn from(_: Auto) -> Self {
        Self::Auto
    }
}

/// Dimensión (width/height/min/max/basis): absoluto lógico, porcentaje o
/// `Auto`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    /// Longitud absoluta en px lógicos.
    Absolute(f32),
    /// Porcentaje relativo al contenedor.
    Percent(Percent),
    /// `auto` (tamaño intrínseco/contenido).
    Auto,
}

impl Extent {
    /// Valor absoluto o porcentaje original (sin normalizar).
    #[must_use]
    pub fn value(self) -> f32 {
        match self {
            Self::Absolute(value) => value,
            Self::Percent(percent) => percent.value(),
            Self::Auto => 0.0,
        }
    }

    /// Convierte al `Dimension` de taffy (`size`, `flex_basis`).
    #[must_use]
    pub(crate) fn into_dimension(self) -> Dimension {
        match self {
            Self::Absolute(value) => Dimension::length(value),
            Self::Percent(percent) => dimension_percent(percent_fraction(percent)),
            Self::Auto => Dimension::auto(),
        }
    }

    /// Convierte a `LengthPercentageAuto` (taffy 0.15 usa ese tipo para
    /// `min_size`/`max_size`).
    #[must_use]
    pub(crate) fn into_lpa(self) -> LengthPercentageAuto {
        self.into_length_auto().into_taffy()
    }

    fn into_length_auto(self) -> LengthAuto {
        match self {
            Self::Absolute(value) => LengthAuto::Absolute(value),
            Self::Percent(percent) => LengthAuto::Percent(percent),
            Self::Auto => LengthAuto::Auto,
        }
    }
}

impl From<f32> for Extent {
    fn from(value: f32) -> Self {
        Self::Absolute(value)
    }
}

impl From<f64> for Extent {
    fn from(value: f64) -> Self {
        Self::Absolute(value as f32)
    }
}

impl From<Percent> for Extent {
    fn from(value: Percent) -> Self {
        Self::Percent(value)
    }
}

impl From<Auto> for Extent {
    fn from(_: Auto) -> Self {
        Self::Auto
    }
}

impl From<Extent> for Dimension {
    fn from(value: Extent) -> Self {
        value.into_dimension()
    }
}

impl From<Extent> for LengthPercentageAuto {
    fn from(value: Extent) -> Self {
        value.into_lpa()
    }
}

impl From<Length> for LengthPercentage {
    fn from(value: Length) -> Self {
        value.into_taffy()
    }
}

impl From<LengthAuto> for LengthPercentageAuto {
    fn from(value: LengthAuto) -> Self {
        value.into_taffy()
    }
}

/// Porcentaje de taffy (`LengthPercentage`), tipado por el retorno.
fn lp_percent(fraction: f32) -> LengthPercentage {
    style_helpers::percent(fraction)
}

/// Porcentaje de taffy (`Dimension`), tipado por el retorno.
fn dimension_percent(fraction: f32) -> Dimension {
    style_helpers::percent(fraction)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::taffy::style_helpers;

    fn lp(value: f32) -> LengthPercentage {
        style_helpers::percent(value)
    }

    fn dimension(value: f32) -> Dimension {
        style_helpers::percent(value)
    }

    #[test]
    fn builders_2b_units_percent_normalizes_by_hundred() {
        assert_eq!(percent(50.0), Percent(50.0));
        assert!((percent(50.0).fraction() - 0.5).abs() < f32::EPSILON);
        assert!((percent(50.0).value() - 50.0).abs() < f32::EPSILON);
        assert_eq!(
            Length::from(percent(50.0)).into_taffy(),
            lp(0.5),
            "percent(50.0) es fracción 0.5"
        );
    }

    #[test]
    fn builders_2b_units_percent_above_hundred_not_clamped() {
        assert!((percent(150.0).fraction() - 1.5).abs() < f32::EPSILON);
        assert_eq!(Length::from(percent(150.0)).into_taffy(), lp(1.5));
        assert_eq!(
            Extent::from(percent(150.0)).into_dimension(),
            dimension(1.5)
        );
    }

    #[test]
    fn builders_2b_units_absolute_conversions() {
        assert_eq!(
            Length::from(10.0).into_taffy(),
            LengthPercentage::length(10.0)
        );
        assert_eq!(
            LengthAuto::from(10.0).into_taffy(),
            LengthPercentageAuto::length(10.0)
        );
        assert_eq!(Extent::from(10.0).into_dimension(), Dimension::length(10.0));
        assert_eq!(
            Extent::from(10.0).into_lpa(),
            LengthPercentageAuto::length(10.0)
        );
    }

    #[test]
    fn builders_2b_units_auto_conversions() {
        assert_eq!(
            LengthAuto::from(auto()).into_taffy(),
            LengthPercentageAuto::auto()
        );
        assert_eq!(Extent::from(auto()).into_dimension(), Dimension::auto());
        assert_eq!(
            Extent::from(auto()).into_lpa(),
            LengthPercentageAuto::auto()
        );
    }

    #[test]
    fn builders_2b_units_negative_values_pass_through() {
        assert_eq!(
            Length::from(-12.0).into_taffy(),
            LengthPercentage::length(-12.0)
        );
        assert_eq!(
            LengthAuto::from(-12.0).into_taffy(),
            LengthPercentageAuto::length(-12.0)
        );
        assert_eq!(
            Extent::from(-12.0).into_dimension(),
            Dimension::length(-12.0)
        );
    }

    #[test]
    fn builders_2b_units_nan_not_sanitized() {
        assert!(Length::from(f32::NAN).value().is_nan());
        assert!(percent(f32::NAN).fraction().is_nan());
        assert_eq!(
            format!("{:?}", Length::from(f32::NAN).into_taffy()),
            format!("{:?}", LengthPercentage::length(f32::NAN)),
            "NaN no se sanea al convertir"
        );
        assert_eq!(
            format!("{:?}", Extent::from(f32::NAN).into_dimension()),
            format!("{:?}", Dimension::length(f32::NAN))
        );
        assert_eq!(
            format!("{:?}", Extent::from(f32::NAN).into_lpa()),
            format!("{:?}", LengthPercentageAuto::length(f32::NAN))
        );
    }

    #[test]
    fn builders_2b_units_public_traits() {
        let extent = Extent::from(percent(25.0));
        let copied = extent;
        assert_eq!(extent, copied, "Copy");
        assert_eq!(format!("{extent:?}"), "Percent(Percent(25.0))");
    }
}
