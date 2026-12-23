//! Builders de UI (fase 2B).
//!
//! Infraestructura común de los builders: unidades lógicas tipadas, setters de
//! layout compartidos y configuraciones independientes del árbol que la
//! terminal de montaje convierte en nodos.
//!
//! # Módulos
//!
//! - [`units`]: [`Length`], [`LengthAuto`], [`Extent`], [`Percent`], [`Auto`] y
//!   las funciones [`percent`]/[`auto`] (unidades **lógicas**, porcentajes en
//!   tanto por ciento).
//! - [`container`]: [`ContainerConfig`], la configuración reutilizable de un
//!   contenedor (props + indicador de scroll + overflow + color de borde), y
//!   [`ContainerBuilder`], su builder ligado a `UiContext`.
//! - [`text`]: [`TextBuilder`], builder de texto con `content` como fuente
//!   única y tipografía por setters.
//! - [`text_field`]: [`TextFieldBuilder`], builder de campo de texto con
//!   props reales del control, estilo tipográfico y eventos acumulativos.
//! - [`text_area`]: [`TextAreaBuilder`], builder del área de texto multilínea
//!   con props reales, modos de altura y `on_change` acumulativo.
//! - [`selectable_text`]: [`SelectableTextBuilder`], builder de texto estático
//!   seleccionable con props reales (sin eventos de edición).
//!
//! `layout` es interno del crate: solo expone operaciones sobre `&mut Style` y
//! la macro que genera los métodos encadenables.

pub(crate) mod layout;

pub mod container;
pub mod selectable_text;
pub mod text;
pub mod text_area;
pub mod text_field;
pub mod units;

pub use container::{ContainerBuilder, ContainerConfig};
pub use selectable_text::SelectableTextBuilder;
pub use text::TextBuilder;
pub use text_area::TextAreaBuilder;
pub use text_field::TextFieldBuilder;
pub use units::{Auto, Extent, Length, LengthAuto, Percent, auto, percent};
