//! Controles base del framework (F-06).
//!
//! Cada control expone un *contrato semántico* propio, independiente de cómo
//! esté pintado en el motor. Los contratos que comparten todos los controles
//! de este módulo son:
//!
//! - **`on_activate` ≠ `on_click`**: la activación es la intención semántica
//!   del usuario (pulsar un botón, marcar un checkbox, confirmar una edición),
//!   no un evento de puntero. Un control puede activarse con teclado, foco,
//!   gesto o API programática, y en todos esos casos debe emitir la misma
//!   activación. Los eventos crudos de puntero (`on_click` y similares) quedan
//!   en la capa de composición y nunca sustituyen a `on_activate`.
//! - **Controlado vs no-controlado**: un control puede recibir su estado desde
//!   el exterior (controlado: quien lo monta es la fuente de verdad y el
//!   control solo refleja y notifica) o mantenerlo internamente (no
//!   controlado: el control es dueño del estado y lo expone para lectura). El
//!   mismo tipo no mezcla ambos modos: la elección se hace al montarlo.
//! - **Valor, edición, validación y eventos separados**: el valor persistido,
//!   la edición en curso, el resultado de validación y las notificaciones de
//!   evento son conceptos distintos. Un control de texto no valida al pintar,
//!   ni notifica cada pulsación como si fuera una confirmación; la edición se
//!   confirma o se descarta explícitamente y solo entonces cambia el valor.
//! - **Estados solo de pintura**: los estados visuales (hover, foco, pulsado,
//!   deshabilitado, error) se resuelven como *paint-only* según M-04: cambian
//!   cómo se dibuja el control, no su modelo lógico ni su jerarquía de scopes.
//!   Un estado visual nunca crea, destruye ni reordena recursos.
//!
//! Los ítems se acceden por su ruta completa (por ejemplo
//! [`button::mount_button`]); este módulo no re-exporta los controles.
//!
//! # Módulos
//!
//! - [`button`]: botón con activación semántica.
//! - [`checkbox`]: checkbox booleano con estado controlado o no-controlado.
//! - [`switch`]: interruptor booleano controlado por una señal.
//! - [`slider`]: control de rango numérico controlado por una señal.
//! - [`text_field`]: campo de texto con edición, validación y confirmación
//!   separadas del valor.
//! - [`text_area`]: área de texto multilínea con wrap, scroll vertical y
//!   `on_change` (sin submit: Enter inserta `\n`).
//! - [`dialog`]: diálogo modal con capa de fondo, panel centrado, foco inicial
//!   y restauración (trap v1 limitado: el engine aún no tiene `Tab`, M-06).
//! - [`menu`]: menú emergente anclado, montado en un portal y registrado en el
//!   overlay host (cierre al morir el ancla, contrato M-07).
//! - [`selectable_text`]: texto estático de solo lectura, seleccionable y
//!   copiable (opt-in), con portapapeles elegible al montar.

pub mod button;
pub mod checkbox;
pub mod dialog;
pub mod editor_style;
pub mod menu;
pub mod selectable_text;
pub mod slider;
pub mod switch;
pub mod text_area;
pub mod text_field;

pub use editor_style::EditorTextStyle;
