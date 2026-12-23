//! Montaje interpretado de IR `view!`, disponible en debug y release.
//!
//! `parse` se exporta únicamente con la feature `view-runtime`; `mount_ir`
//! recibe la IR ya parseada y no depende del parser.

use std::{error::Error, fmt};

use engine::{
    taffy::Dimension,
    tree::{ScrollPolicy, WidgetId},
};
use ui_view::{Kind, PropName, Value, ViewChild, ViewNode};

use crate::{UiContext, hot};

/// Contexto del intérprete. En esta versión, solo se aceptan IR sin bindings
/// ni acciones; esas referencias requieren los resolvers compilados de `view!`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Env;

/// Fallo al montar una IR interpretada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountError {
    /// La IR solicita una referencia dinámica que `Env` no contiene.
    MissingReference(String),
    /// La sintaxis válida contiene una expresión Rust no evaluable desde IR.
    UnsupportedValue {
        /// Key del nodo que contiene el valor no soportado.
        key: String,
        /// Nombre canónico de la propiedad.
        prop: &'static str,
    },
    /// La IR contiene un bloque de flujo (if/for) que requiere un entorno
    /// reactivo compilado.
    UnsupportedFlow,
    /// No se pudo establecer el contexto visual del hijo.
    Parent(String),
    /// Falta una propiedad necesaria para el nodo.
    MissingProperty {
        /// Key del nodo incompleto.
        key: String,
        /// Nombre canónico de la propiedad requerida.
        prop: &'static str,
    },
}

impl fmt::Display for MountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingReference(name) => write!(f, "referencia no registrada en Env: {name}"),
            Self::UnsupportedValue { key, prop } => {
                write!(f, "valor de {prop} no interpretable en el nodo {key:?}")
            }
            Self::UnsupportedFlow => write!(f, "los bloques if/for requieren una vista compilada"),
            Self::Parent(error) => write!(f, "no se pudo montar un hijo: {error}"),
            Self::MissingProperty { key, prop } => {
                write!(f, "falta la propiedad {prop} en el nodo {key:?}")
            }
        }
    }
}

impl Error for MountError {}

/// Parsea la sintaxis de `view!` en runtime cuando `ui` se compiló con
/// `features = ["view-runtime"]`.
#[cfg(feature = "view-runtime")]
pub use ui_view::parse_view as parse;

/// Monta la IR bajo el padre actual de `ui`.
///
/// # Errors
/// Devuelve error si la vista contiene `bind`, `action`, expresiones Rust o
/// bloques de flujo, ya que requieren resolvers disponibles en una expansión
/// compilada de `view!`.
pub fn mount_ir(
    ui: &mut UiContext<'_>,
    node: &ViewNode,
    _env: &Env,
) -> Result<WidgetId, MountError> {
    check_references(node)?;
    mount_node(ui, node)
}

fn check_references(node: &ViewNode) -> Result<(), MountError> {
    for (prop, value) in &node.props {
        if let Value::Bind(name) | Value::Action(name) = value {
            return Err(MountError::MissingReference(name.clone()));
        }
        if matches!(value, Value::Expr(_)) {
            return Err(MountError::UnsupportedValue {
                key: node.key.clone(),
                prop: prop.as_str(),
            });
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(node) => check_references(node)?,
            ViewChild::If(_) | ViewChild::For(_) | ViewChild::Component { .. } => {
                return Err(MountError::UnsupportedFlow);
            }
        }
    }
    Ok(())
}

fn number(node: &ViewNode, prop: PropName) -> Option<f32> {
    node.props.iter().find_map(|(p, value)| {
        (*p == prop).then_some(value).and_then(|v| match v {
            Value::Num(n) => Some(*n as f32),
            _ => None,
        })
    })
}

fn string(node: &ViewNode, prop: PropName) -> Option<&str> {
    node.props.iter().find_map(|(p, value)| {
        (*p == prop).then_some(value).and_then(|v| match v {
            Value::Str(s) => Some(s.as_str()),
            _ => None,
        })
    })
}

fn color(node: &ViewNode, prop: PropName) -> Option<[f32; 4]> {
    node.props.iter().find_map(|(p, value)| {
        (*p == prop).then_some(value).and_then(|v| match v {
            Value::Color(rgb, alpha) => Some(crate::__view::srgb_rgba_from_hex(*rgb, *alpha)),
            _ => None,
        })
    })
}

fn dimension(node: &ViewNode, prop: PropName) -> Option<Dimension> {
    node.props.iter().find_map(|(p, value)| {
        (*p == prop).then_some(value).and_then(|v| match v {
            Value::Num(n) => Some(Dimension::length(*n as f32)),
            Value::Str(s) if s == "100%" => Some(Dimension::percent(1.0)),
            Value::Str(s) if s == "auto" => Some(Dimension::auto()),
            _ => None,
        })
    })
}

fn mount_node(ui: &mut UiContext<'_>, node: &ViewNode) -> Result<WidgetId, MountError> {
    let id = match node.kind {
        Kind::Column | Kind::Row | Kind::Scroll => {
            let direction = string(node, PropName::Direction).unwrap_or("vertical");
            let mut builder = if node.kind == Kind::Row
                || (node.kind == Kind::Scroll && direction == "horizontal")
            {
                ui.row()
            } else {
                ui.column()
            };
            if node.kind == Kind::Scroll {
                builder = builder.scroll_policy(if direction == "horizontal" {
                    ScrollPolicy::HORIZONTAL
                } else {
                    ScrollPolicy::VERTICAL
                });
            }
            if let Some(v) = number(node, PropName::Padding) {
                builder = builder.padding(v);
            }
            if let Some(v) = number(node, PropName::Gap) {
                builder = builder.gap(v);
            }
            if let Some(v) = number(node, PropName::Radius) {
                builder = builder.radius(v);
            }
            let id = builder.mount().id();
            if node.restores_scroll() {
                crate::restore::__view_scroll(ui, &node.key, id);
            }
            for child in &node.children {
                let ViewChild::Node(child) = child else {
                    return Err(MountError::UnsupportedFlow);
                };
                ui.with_parent(id, |child_ui| mount_node(child_ui, child))
                    .map_err(|error| MountError::Parent(error.to_string()))??;
            }
            id
        }
        Kind::Text => {
            let text = string(node, PropName::Text).ok_or_else(|| MountError::MissingProperty {
                key: node.key.clone(),
                prop: "text",
            })?;
            ui.text(text).mount().id()
        }
        Kind::Button => {
            let text = string(node, PropName::Text).ok_or_else(|| MountError::MissingProperty {
                key: node.key.clone(),
                prop: "text",
            })?;
            crate::__view::mount_button(ui, text, None).id()
        }
        Kind::TextField => {
            let text = string(node, PropName::Text).unwrap_or("");
            let placeholder = string(node, PropName::Placeholder).unwrap_or("");
            let handle = ui.with_view_context(|cx| {
                crate::__view::mount_view_text_field(
                    cx,
                    text.to_owned(),
                    placeholder,
                    None,
                    dimension(node, PropName::Width),
                    dimension(node, PropName::Height),
                    color(node, PropName::Color),
                    color(node, PropName::Background),
                )
            });
            if node.flag(PropName::Secure) {
                handle.mark_secure();
            } else if node.is_sensitive_editor() {
                handle.mark_sensitive();
            }
            handle.id()
        }
        Kind::TextArea => {
            let text = string(node, PropName::Text).unwrap_or("");
            let placeholder = string(node, PropName::Placeholder).unwrap_or("");
            let handle = ui.with_view_context(|cx| {
                crate::__view::mount_view_text_area(
                    cx,
                    text.to_owned(),
                    placeholder,
                    None,
                    dimension(node, PropName::Width),
                    dimension(node, PropName::Height),
                    color(node, PropName::Color),
                    color(node, PropName::Background),
                )
            });
            if node.flag(PropName::Secure) {
                handle.mark_secure();
            } else if node.is_sensitive_editor() {
                handle.mark_sensitive();
            }
            handle.id()
        }
        Kind::Checkbox => {
            let label =
                string(node, PropName::Label).ok_or_else(|| MountError::MissingProperty {
                    key: node.key.clone(),
                    prop: "label",
                })?;
            let mut handle = crate::__view::mount_checkbox_local(ui, label, false, None);
            handle.set_check_color(ui.tree_mut(), color(node, PropName::CheckColor));
            handle.id()
        }
        Kind::Switch => {
            let label =
                string(node, PropName::Label).ok_or_else(|| MountError::MissingProperty {
                    key: node.key.clone(),
                    prop: "label",
                })?;
            let value = engine::state::Signal::new(false);
            crate::__view::mount_switch(ui, label, &value, None).id()
        }
        Kind::Slider => {
            let label = string(node, PropName::A11yLabel)
                .or_else(|| string(node, PropName::Label))
                .ok_or_else(|| MountError::MissingProperty {
                    key: node.key.clone(),
                    prop: "label",
                })?;
            let min = number(node, PropName::Min).unwrap_or(0.0);
            let max = number(node, PropName::Max).unwrap_or(100.0);
            let value = engine::state::Signal::new(number(node, PropName::Value).unwrap_or(min));
            crate::__view::mount_slider(
                ui,
                crate::controls::slider::SliderProps {
                    label: label.to_owned(),
                    min,
                    max,
                    step: number(node, PropName::Step),
                    width: number(node, PropName::Width).unwrap_or(200.0),
                    value,
                    on_change: None,
                },
            )
            .id()
        }
        Kind::Image => {
            let source =
                string(node, PropName::Src).ok_or_else(|| MountError::MissingProperty {
                    key: node.key.clone(),
                    prop: "src",
                })?;
            let mut builder = ui.image(source);
            if let Some(v) = number(node, PropName::Width) {
                builder = builder.width(v);
            }
            if let Some(v) = number(node, PropName::Height) {
                builder = builder.height(v);
            }
            if let Some(v) = number(node, PropName::Radius) {
                builder = builder.radius(v);
            }
            builder = builder.fit(match string(node, PropName::Fit).unwrap_or("contain") {
                "cover" => crate::Fit::Cover,
                "fill" => crate::Fit::Fill,
                "none" => crate::Fit::None,
                _ => crate::Fit::Contain,
            });
            if let Some(v) = color(node, PropName::Placeholder) {
                builder = builder.placeholder(v);
            }
            builder.mount().id()
        }
    };
    let scope = ui.scope().clone();
    hot::mount_common_style(ui.tree_mut(), id, node.kind, &node.props, &scope);
    crate::__view::describe_view_node(ui, id, node.kind, &node.props);
    Ok(id)
}
