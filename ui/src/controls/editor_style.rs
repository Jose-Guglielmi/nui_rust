//! Estilo tipográfico y de color compartido por los editores de texto.
//!
//! [`EditorTextStyle`] agrupa *overrides* opcionales que se aplican **después**
//! de resolver los valores de props y tema. Un campo en `None` deja intacto el
//! valor previo, por lo que [`EditorTextStyle::default()`] reproduce exactamente
//! el comportamiento clásico de `mount_text_field`, `mount_text_area` y
//! `mount_selectable_text`.
//!
//! # Cobertura real por editor
//!
//! | Campo | `TextField` | `TextArea` | `SelectableText` |
//! | --- | --- | --- | --- |
//! | `font_size` | sí | sí | sí |
//! | `text_color` | sí | sí | sí (`color`) |
//! | `placeholder_color` | sí | sí | no aplica |
//! | `caret_color` | sí | sí | no aplica |
//! | `caret_width` | sí | sí | no aplica |
//! | `selection_color` | sí | sí | sí |
//!
//! Esta estructura conserva deliberadamente su lista pública original para no
//! romper a consumidores que la construyen con literales completos. El peso,
//! interlineado, alineación y fondo se configuran por los métodos específicos
//! de builders/handles de editores; `font_family` aún no se expone.
//!
//! # Persistencia
//!
//! Los editores guardan estos valores en sus `visuals` del engine y los
//! reaplican en cada `sync_visuals` (foco, blur, edición, tema). La capa `ui`
//! solo repinta el fondo del `TextField` según el estado; nunca re-deriva los
//! colores de texto, placeholder, caret ni selección, así que los overrides
//! persisten.

use engine::selectable_text::SelectableTextOpts;
use engine::text_area::TextAreaOpts;
use engine::text_field::TextFieldOpts;

/// Overrides opcionales de tipografía y color para los editores de texto.
///
/// Todos los campos son `Option`: `None` conserva el valor derivado de props y
/// tema. Los colores son RGBA sRGB en `0.0..=1.0` (igual que [`engine::tree::Paint`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EditorTextStyle {
    /// Tamaño de fuente en px lógicos. Valores no finitos o `< 1.0` los sanea
    /// el engine a `1.0`.
    pub font_size: Option<f32>,
    /// Color del texto confirmado (label del `TextField`, texto del `TextArea`
    /// y texto estático del `SelectableText`).
    pub text_color: Option<[f32; 4]>,
    /// Color del placeholder nativo (`TextField`/`TextArea`). Ignorado por
    /// `SelectableText`, que no tiene placeholder.
    pub placeholder_color: Option<[f32; 4]>,
    /// Color del caret (`TextField`/`TextArea`). Ignorado por
    /// `SelectableText`.
    pub caret_color: Option<[f32; 4]>,
    /// Ancho del caret en px lógicos (`TextField`/`TextArea`). Ignorado por
    /// `SelectableText`.
    pub caret_width: Option<f32>,
    /// Color del rectángulo de selección; normalmente lleva alpha.
    pub selection_color: Option<[f32; 4]>,
}

impl EditorTextStyle {
    /// Aplica los campos soportados por `TextFieldOpts`.
    pub(crate) fn apply_to_text_field(&self, opts: &mut TextFieldOpts) {
        if let Some(font_size) = self.font_size {
            opts.font_size = font_size;
        }
        if let Some(text_color) = self.text_color {
            opts.text_color = text_color;
        }
        if let Some(placeholder_color) = self.placeholder_color {
            opts.placeholder_color = placeholder_color;
        }
        if let Some(caret_color) = self.caret_color {
            opts.caret_color = caret_color;
        }
        if let Some(caret_width) = self.caret_width {
            opts.caret_width = caret_width;
        }
        if let Some(selection_color) = self.selection_color {
            opts.selection_color = selection_color;
        }
    }

    /// Aplica los campos soportados por `TextAreaOpts`.
    pub(crate) fn apply_to_text_area(&self, opts: &mut TextAreaOpts) {
        if let Some(font_size) = self.font_size {
            opts.font_size = font_size;
        }
        if let Some(text_color) = self.text_color {
            opts.text_color = text_color;
        }
        if let Some(placeholder_color) = self.placeholder_color {
            opts.placeholder_color = placeholder_color;
        }
        if let Some(caret_color) = self.caret_color {
            opts.caret_color = caret_color;
        }
        if let Some(caret_width) = self.caret_width {
            opts.caret_width = caret_width;
        }
        if let Some(selection_color) = self.selection_color {
            opts.selection_color = selection_color;
        }
    }

    /// Aplica los campos soportados por `SelectableTextOpts`; placeholder y
    /// caret se ignoran porque ese editor no los tiene.
    pub(crate) fn apply_to_selectable_text(&self, opts: &mut SelectableTextOpts) {
        if let Some(font_size) = self.font_size {
            opts.font_size = font_size;
        }
        if let Some(text_color) = self.text_color {
            opts.color = text_color;
        }
        if let Some(selection_color) = self.selection_color {
            opts.selection_color = selection_color;
        }
    }
}
