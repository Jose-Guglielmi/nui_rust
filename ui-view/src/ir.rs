//! IR independiente del árbol del lenguaje declarativo `view!`.
//!
//! Este módulo define el árbol sintáctico mínimo de una vista (`ViewNode`),
//! la codificación textual estable que se usa como artefacto de depuración
//! ([`encode`]) y su lector ([`decode`]). No depende de `syn` ni de ningún
//! otro crate: solo `std`.
//!
//! El formato es propio, legible y estable: cada nodo es `Kind { key="..."
//! prop=valor ... hijo { ... } }`, con el cuerpo entre llaves para que el
//! límite entre hermanos no dependa de los espacios. Los strings se escapan
//! con comillas dobles y secuencias tipo Rust (`\\`, `\"`, `\n`, `\r`, `\t`,
//! `\u{...}`).

use std::collections::HashSet;
use std::fmt;

/// Tipo de nodo de una vista.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Contenedor en columna.
    Column,
    /// Contenedor en fila.
    Row,
    /// Contenedor scrolleable (columna por defecto).
    Scroll,
    /// Imagen raster.
    Image,
    /// Texto.
    Text,
    /// Botón.
    Button,
    /// Campo de texto de una línea.
    TextField,
    /// Área de texto multilínea.
    TextArea,
    /// Casilla de verificación.
    Checkbox,
    /// Interruptor binario.
    Switch,
    /// Control de rango numérico.
    Slider,
}

impl Kind {
    /// Nombre canónico del kind (el que usa la codificación y la sintaxis).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Column => "Column",
            Self::Row => "Row",
            Self::Scroll => "Scroll",
            Self::Image => "Image",
            Self::Text => "Text",
            Self::Button => "Button",
            Self::TextField => "TextField",
            Self::TextArea => "TextArea",
            Self::Checkbox => "Checkbox",
            Self::Switch => "Switch",
            Self::Slider => "Slider",
        }
    }

    /// Reconoce un kind por su nombre canónico.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "Column" => Some(Self::Column),
            "Row" => Some(Self::Row),
            "Scroll" => Some(Self::Scroll),
            "Image" => Some(Self::Image),
            "Text" => Some(Self::Text),
            "Button" => Some(Self::Button),
            "TextField" => Some(Self::TextField),
            "TextArea" => Some(Self::TextArea),
            "Checkbox" => Some(Self::Checkbox),
            "Switch" => Some(Self::Switch),
            "Slider" => Some(Self::Slider),
            _ => None,
        }
    }

    /// Si el kind admite nodos hijos.
    #[must_use]
    pub const fn accepts_children(self) -> bool {
        matches!(self, Self::Column | Self::Row | Self::Scroll)
    }

    /// Si `prop` está permitida en este kind.
    #[must_use]
    pub const fn allows(self, prop: PropName) -> bool {
        if matches!(prop, PropName::MaxLines) {
            return matches!(self, Self::Text);
        }
        let common = matches!(
            prop,
            PropName::Background
                | PropName::Color
                | PropName::Radius
                | PropName::Padding
                | PropName::Margin
                | PropName::Width
                | PropName::Height
                | PropName::Grow
                | PropName::Shrink
                | PropName::MinWidth
                | PropName::MaxWidth
                | PropName::MinHeight
                | PropName::MaxHeight
                | PropName::FontSize
                | PropName::Weight
                | PropName::LineHeight
                | PropName::TextAlign
                | PropName::MaxLines
                | PropName::Border
                | PropName::BorderColor
                | PropName::Opacity
                | PropName::AlignSelf
                | PropName::A11yLabel
        );
        common
            || match self {
                Self::Column | Self::Row => {
                    matches!(
                        prop,
                        PropName::Gap
                            | PropName::Align
                            | PropName::Justify
                            | PropName::Wrap
                            | PropName::OnClick
                            | PropName::OnBack
                    )
                }
                Self::Scroll => matches!(
                    prop,
                    PropName::Gap
                        | PropName::Align
                        | PropName::Justify
                        | PropName::Wrap
                        | PropName::Direction
                        | PropName::OnBack
                        | PropName::Restore
                ),
                Self::Image => matches!(
                    prop,
                    PropName::Src | PropName::Fit | PropName::Placeholder | PropName::Alt
                ),
                Self::Text => matches!(prop, PropName::Text),
                Self::Button => matches!(prop, PropName::Text | PropName::OnClick),
                Self::TextField => matches!(
                    prop,
                    PropName::Text
                        | PropName::Placeholder
                        | PropName::PlaceholderColor
                        | PropName::ImeAction
                        | PropName::CaretColor
                        | PropName::FocusBorderColor
                        | PropName::OnSubmit
                        | PropName::OnEnter
                        | PropName::OnBackspaceAtStart
                        | PropName::OnChange
                        | PropName::EditorRef
                        | PropName::Secure
                        | PropName::Sensitive
                        | PropName::Restore
                        | PropName::RestoreFocus
                ),
                Self::TextArea => matches!(
                    prop,
                    PropName::Text
                        | PropName::Placeholder
                        | PropName::PlaceholderColor
                        | PropName::CaretColor
                        | PropName::FocusBorderColor
                        | PropName::OnEnter
                        | PropName::OnBackspaceAtStart
                        | PropName::OnChange
                        | PropName::EditorRef
                        | PropName::Secure
                        | PropName::Sensitive
                        | PropName::Restore
                        | PropName::RestoreFocus
                ),
                Self::Checkbox => matches!(
                    prop,
                    PropName::Label | PropName::Checked | PropName::OnChange | PropName::CheckColor
                ),
                Self::Switch => matches!(
                    prop,
                    PropName::Label | PropName::Checked | PropName::OnChange
                ),
                Self::Slider => matches!(
                    prop,
                    PropName::Label
                        | PropName::Value
                        | PropName::Min
                        | PropName::Max
                        | PropName::Step
                        | PropName::OnChange
                ),
            }
    }
}

macro_rules! define_prop_names {
    ($( $(#[$doc:meta])* $variant:ident => $name:literal, )+) => {
        /// Nombre de una prop de un nodo de la vista.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum PropName {
            $($(#[$doc])* $variant,)+
        }

        impl PropName {
            /// Todas las props conocidas, generadas junto con el enum.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// Nombre canónico de la prop.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)+
                }
            }

            /// Reconoce una prop por su nombre canónico.
            #[must_use]
            pub fn parse(name: &str) -> Option<Self> {
                if name == "font_weight" {
                    return Some(Self::Weight);
                }
                Self::ALL
                    .iter()
                    .copied()
                    .find(|prop| prop.as_str() == name)
            }

            /// Indica si la prop se aplica mediante la ruta compartida de
            /// estilo/semántica de `view!`, en vez del builder específico del
            /// nodo. El macro compilado y el montador hot/IR usan esta misma
            /// clasificación para evitar divergencias de aceptación.
            #[must_use]
            pub const fn is_common_view_prop(self) -> bool {
                matches!(
                    self,
                    Self::Background
                        | Self::Color
                        | Self::Radius
                        | Self::Padding
                        | Self::Margin
                        | Self::Width
                        | Self::Height
                        | Self::Grow
                        | Self::Shrink
                        | Self::MinWidth
                        | Self::MaxWidth
                        | Self::MinHeight
                        | Self::MaxHeight
                        | Self::FontSize
                        | Self::Weight
                        | Self::LineHeight
                        | Self::TextAlign
                        | Self::MaxLines
                        | Self::Border
                        | Self::BorderColor
                        | Self::Opacity
                        | Self::AlignSelf
                        | Self::Wrap
                        | Self::CheckColor
                        | Self::PlaceholderColor
                        | Self::ImeAction
                        | Self::A11yLabel
                        | Self::Alt
                )
            }
        }
    };
}

define_prop_names! {
    /// `padding`: relleno uniforme (Column/Row).
    Padding => "padding",
    /// `margin`: margen uniforme.
    Margin => "margin",
    /// `gap`: separación entre hijos (Column/Row).
    Gap => "gap",
    /// `background`: color de fondo (Column/Row).
    Background => "background",
    /// `radius`: radio de esquinas (Column/Row).
    Radius => "radius",
    /// `text`: contenido textual (Text/Button).
    Text => "text",
    /// `font_size`: tamaño de fuente (Text).
    FontSize => "font_size",
    /// `color`: color del texto (Text).
    Color => "color",
    /// `on_click`: activación (Button).
    OnClick => "on_click",
    /// Acción que puede consumir Back/Escape para la vista raíz.
    OnBack => "on_back",
    /// Acción ejecutada al enviar el TextField.
    OnSubmit => "on_submit",
    /// Acción interceptable de Enter en un editor.
    OnEnter => "on_enter",
    /// Acción al borrar al inicio de un editor.
    OnBackspaceAtStart => "on_backspace_at_start",
    /// Referencia declarativa al editor, asociada a una ruta del modelo.
    EditorRef => "editor_ref",
    /// Editor de contraseña: semántica segura y, además, dato sensible.
    Secure => "secure",
    /// Contenido sensible de un editor, aunque su texto siga visible.
    Sensitive => "sensitive",
    /// `false`: el editor no guarda borrador, cursor ni selección, y el
    /// `Scroll` no vuelve a su posición.
    Restore => "restore",
    /// `false`: la restauración de estado no le devuelve el foco al editor.
    RestoreFocus => "restore_focus",
    /// Ancho del contenedor.
    Width => "width",
    /// Alto del contenedor.
    Height => "height",
    /// `flex-grow`.
    Grow => "grow",
    /// `flex-shrink`.
    Shrink => "shrink",
    /// Límites de tamaño.
    /// Ancho mínimo.
    MinWidth => "min_width",
    /// Ancho máximo.
    MaxWidth => "max_width",
    /// Alto mínimo.
    MinHeight => "min_height",
    /// Alto máximo.
    MaxHeight => "max_height",
    /// Alineación cruzada del contenedor.
    Align => "align",
    /// Distribución principal del contenedor.
    Justify => "justify",
    /// Peso del texto.
    Weight => "weight",
    /// Interlineado tipográfico como múltiplo del tamaño de fuente.
    LineHeight => "line_height",
    /// Alineación horizontal del texto del editor.
    TextAlign => "text_align",
    /// Máximo de líneas con elipsis del texto.
    MaxLines => "max_lines",
    /// Estilos visuales comunes.
    Border => "border",
    /// Color del borde.
    BorderColor => "border_color",
    /// Opacidad aplicada al subárbol.
    Opacity => "opacity",
    /// Alineación individual en el eje cruzado.
    AlignSelf => "align_self",
    /// Ajuste de línea en contenedores flex.
    Wrap => "wrap",
    /// Placeholder de los editores.
    Placeholder => "placeholder",
    /// Acción que se anuncia a un IME para Enter (solo TextField).
    ImeAction => "ime_action",
    /// Color del texto de ayuda de los editores.
    PlaceholderColor => "placeholder_color",
    /// Color del cursor de edición.
    CaretColor => "caret_color",
    /// Color del borde cuando el editor tiene foco.
    FocusBorderColor => "focus_border_color",
    /// Etiqueta del checkbox.
    Label => "label",
    /// Valor controlado del checkbox.
    Checked => "checked",
    /// Valor numérico controlado del slider.
    Value => "value",
    /// Límite inferior del slider.
    Min => "min",
    /// Límite superior del slider.
    Max => "max",
    /// Paso opcional del slider.
    Step => "step",
    /// Acción ejecutada al cambiar el checkbox.
    OnChange => "on_change",
    /// Color del indicador marcado.
    CheckColor => "check_color",
    /// Dirección principal del Scroll.
    Direction => "direction",
    /// Source path/expression.
    Src => "src",
    /// Image fit policy.
    Fit => "fit",
    /// Accessible label override.
    A11yLabel => "a11y_label",
    /// Alternative text for an image.
    Alt => "alt",
}

/// Familia tipada de un token de tema admitido por `view!`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    /// Color RGBA del tema.
    Color,
    /// Espaciado reutilizable.
    Spacing,
    /// Radio de esquina.
    Radius,
    /// Tamaño tipográfico.
    FontSize,
    /// Dimensión de control.
    Dimension,
}

impl TokenType {
    /// Nombre breve usado en diagnósticos.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::Spacing => "espaciado",
            Self::Radius => "radio",
            Self::FontSize => "tipografía",
            Self::Dimension => "dimensión",
        }
    }
}

/// Devuelve la familia del token conocido, o `None` si no existe.
#[must_use]
pub fn token_type(name: &str) -> Option<TokenType> {
    match name {
        "background" | "surface" | "on_surface" | "primary" | "on_primary" | "secondary"
        | "on_secondary" | "error" | "focus_ring" | "hover_overlay" | "pressed_overlay"
        | "disabled_overlay" => Some(TokenType::Color),
        "space_sm" | "space_md" | "space_lg" => Some(TokenType::Spacing),
        "radius_sm" | "radius_md" => Some(TokenType::Radius),
        "font_size" => Some(TokenType::FontSize),
        "control_height" => Some(TokenType::Dimension),
        _ => None,
    }
}

/// Familia de token que admite una prop concreta.
#[must_use]
pub fn token_type_for_prop(kind: Kind, prop: PropName) -> Option<TokenType> {
    match prop {
        PropName::Background
        | PropName::Color
        | PropName::BorderColor
        | PropName::PlaceholderColor
        | PropName::CheckColor => Some(TokenType::Color),
        PropName::Placeholder if kind == Kind::Image => Some(TokenType::Color),
        PropName::Padding | PropName::Margin | PropName::Gap => Some(TokenType::Spacing),
        PropName::Radius => Some(TokenType::Radius),
        PropName::FontSize => Some(TokenType::FontSize),
        PropName::Width
        | PropName::Height
        | PropName::MinWidth
        | PropName::MaxWidth
        | PropName::MinHeight
        | PropName::MaxHeight => Some(TokenType::Dimension),
        _ => None,
    }
}

/// Valor de una prop.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Boolean literal.
    Bool(bool),
    /// Literal de string.
    Str(String),
    /// Número (entero o decimal).
    Num(f64),
    /// Color RGB (`0xRRGGBB`) con alfa normalizado `0.0..=1.0`.
    Color(u32, f32),
    /// Referencia tipada a un token de tema, p. ej. `token(primary)`.
    Token(String),
    /// Lectura enlazada a una señal: `bind(<ruta>)`.
    Bind(String),
    /// Acción invocable: `action(<ruta>)`.
    Action(String),
    /// Referencia a un editor del modelo: `ref(<ruta>)`.
    EditorRef(String),
    /// Expresión Rust evaluada al montar la instancia.
    Expr(String),
}

/// Nodo de la IR declarativa.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewNode {
    /// Tipo de nodo.
    pub kind: Kind,
    /// Clave estable y única en toda la vista.
    pub key: String,
    /// Props en orden de aparición.
    pub props: Vec<(PropName, Value)>,
    /// Hijos en orden visual, incluidos bloques de flujo.
    pub children: Vec<ViewChild>,
}

impl ViewNode {
    /// Valor de una prop booleana literal; ausente equivale a `false`.
    #[must_use]
    pub fn flag(&self, prop: PropName) -> bool {
        self.props
            .iter()
            .any(|(found, value)| *found == prop && *value == Value::Bool(true))
    }

    /// Única definición de "editor sensible" para la macro, el montador hot y
    /// `nui dev`: `secure: true` implica `sensitive: true`.
    #[must_use]
    pub fn is_sensitive_editor(&self) -> bool {
        matches!(self.kind, Kind::TextField | Kind::TextArea)
            && (self.flag(PropName::Secure) || self.flag(PropName::Sensitive))
    }

    /// ¿Restaura este `Scroll` su posición? Sí, salvo `restore: false`.
    #[must_use]
    pub fn restores_scroll(&self) -> bool {
        self.kind == Kind::Scroll
            && !self
                .props
                .iter()
                .any(|(found, value)| *found == PropName::Restore && *value == Value::Bool(false))
    }

    /// ¿Guarda este editor su estado de edición? Sí, salvo `restore: false`.
    /// Los sensibles tampoco, pero eso lo decide el registro.
    #[must_use]
    pub fn restores_editor(&self) -> bool {
        matches!(self.kind, Kind::TextField | Kind::TextArea)
            && !self
                .props
                .iter()
                .any(|(found, value)| *found == PropName::Restore && *value == Value::Bool(false))
    }

    /// ¿Puede la restauración devolverle el foco a este editor? Sí, salvo
    /// `restore_focus: false`.
    #[must_use]
    pub fn restores_focus(&self) -> bool {
        matches!(self.kind, Kind::TextField | Kind::TextArea)
            && !self.props.iter().any(|(found, value)| {
                *found == PropName::RestoreFocus && *value == Value::Bool(false)
            })
    }

    /// Rutas `bind(...)` de todos los editores sensibles de la vista,
    /// incluidas las ramas `if`/`else` y los cuerpos `for` sin montar.
    #[must_use]
    pub fn sensitive_binds(&self) -> Vec<String> {
        fn collect(node: &ViewNode, out: &mut Vec<String>) {
            if node.is_sensitive_editor() {
                for (prop, value) in &node.props {
                    if let (PropName::Text, Value::Bind(path)) = (prop, value)
                        && !out.contains(path)
                    {
                        out.push(path.clone());
                    }
                }
            }
            for child in &node.children {
                match child {
                    ViewChild::Node(node) => collect(node, out),
                    ViewChild::If(flow) => {
                        collect(&flow.then_node, out);
                        if let Some(other) = &flow.else_node {
                            collect(other, out);
                        }
                    }
                    ViewChild::For(flow) => collect(&flow.body, out),
                    ViewChild::Component { .. } => {}
                }
            }
        }
        let mut out = Vec::new();
        collect(self, &mut out);
        out
    }
}

/// Hijo declarativo: un widget o un bloque de control de flujo.
#[derive(Debug, Clone, PartialEq)]
pub enum ViewChild {
    /// Nodo visual normal.
    Node(ViewNode),
    /// Condicional reactivo.
    If(IfNode),
    /// Lista reactiva.
    For(ForNode),
    /// Instancia de un componente definido por el usuario.
    Component {
        /// Nombre del tipo de componente.
        name: String,
        /// Clave estable en la vista padre.
        key: String,
        /// Props nombradas.
        props: Vec<(String, Value)>,
        /// Span del identificador del componente en la invocación original.
        #[cfg(feature = "parse")]
        span: ViewSpan,
        /// Spans de nombres de props, alineados con `props`.
        #[cfg(feature = "parse")]
        prop_spans: Vec<ViewSpan>,
    },
}

/// Span diagnóstico conservado por el parser de sintaxis.
#[cfg(feature = "parse")]
#[derive(Clone, Copy, Debug)]
pub struct ViewSpan(pub proc_macro2::Span);

#[cfg(feature = "parse")]
impl PartialEq for ViewSpan {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[cfg(feature = "parse")]
impl Eq for ViewSpan {}

/// Rama condicional reactiva `if`/`else`.
#[derive(Debug, Clone, PartialEq)]
pub struct IfNode {
    /// Ruta a `Signal<bool>`.
    pub cond: String,
    /// Único nodo raíz montado cuando la señal es `true`.
    pub then_node: Box<ViewNode>,
    /// Único nodo raíz montado cuando la señal es `false`, si existe.
    pub else_node: Option<Box<ViewNode>>,
}

/// Lista reactiva reconciliada por clave.
#[derive(Debug, Clone, PartialEq)]
pub struct ForNode {
    /// Identificador del elemento en el cuerpo.
    pub item: String,
    /// Ruta a `Signal<Vec<T>>`.
    pub each: String,
    /// Expresión de clave evaluada sobre el elemento.
    pub key_expr: String,
    /// Único nodo raíz por elemento.
    pub body: Box<ViewNode>,
}

/// Error de decodificación de la IR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrError {
    /// La entrada terminó donde se esperaba más contenido.
    UnexpectedEnd,
    /// Token inesperado en la posición indicada por el texto.
    UnexpectedToken(String),
    /// Kind desconocido.
    UnknownKind(String),
    /// Prop desconocida.
    UnknownProp(String),
    /// Prop conocida pero no permitida en el kind del nodo.
    PropNotAllowed {
        /// Nombre del kind.
        kind: &'static str,
        /// Nombre de la prop.
        prop: String,
    },
    /// Un nodo sin `key`.
    MissingKey,
    /// `key` repetida dentro de la misma vista.
    DuplicateKey(String),
    /// Valor inválido para la prop (tipo o forma).
    InvalidValue {
        /// Nombre de la prop.
        prop: String,
        /// Descripción del valor esperado.
        message: String,
    },
    /// El nodo no admite hijos.
    ChildrenNotAllowed {
        /// Nombre del kind.
        kind: &'static str,
    },
    /// Aparecieron props después del bloque de hijos.
    PropAfterChildren(String),
    /// String mal formado (sin cierre o escape inválido).
    InvalidString(String),
}

impl fmt::Display for IrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEnd => f.write_str("fin inesperado de la IR"),
            Self::UnexpectedToken(token) => write!(f, "token inesperado `{token}`"),
            Self::UnknownKind(name) => write!(f, "kind desconocido `{name}`"),
            Self::UnknownProp(name) => write!(f, "prop desconocida `{name}`"),
            Self::PropNotAllowed { kind, prop } => {
                write!(f, "prop `{prop}` no permitida en {kind}")
            }
            Self::MissingKey => f.write_str("falta la prop `key`"),
            Self::DuplicateKey(key) => write!(f, "key duplicada en la vista: {key:?}"),
            Self::InvalidValue { prop, message } => {
                write!(f, "valor inválido para `{prop}`: se esperaba {message}")
            }
            Self::ChildrenNotAllowed { kind } => write!(f, "{kind} no admite hijos"),
            Self::PropAfterChildren(prop) => {
                write!(f, "prop `{prop}` después del bloque de hijos")
            }
            Self::InvalidString(message) => write!(f, "string inválido: {message}"),
        }
    }
}

impl std::error::Error for IrError {}

/// Codifica `node` en el formato textual estable de la IR.
#[must_use]
pub fn encode(node: &ViewNode) -> String {
    let mut out = String::new();
    write_node(node, &mut out);
    out
}

fn write_node(node: &ViewNode, out: &mut String) {
    out.push_str(node.kind.as_str());
    out.push_str(" { key=");
    write_string(&node.key, out);
    for (name, value) in &node.props {
        out.push(' ');
        out.push_str(name.as_str());
        out.push('=');
        write_value(value, out);
    }
    for child in &node.children {
        out.push(' ');
        match child {
            ViewChild::Node(node) => write_node(node, out),
            ViewChild::Component {
                name, key, props, ..
            } => {
                out.push_str(name);
                out.push_str(" { key=");
                write_string(key, out);
                for (name, value) in props {
                    out.push(' ');
                    out.push_str(name);
                    out.push('=');
                    write_value(value, out);
                }
                out.push('}');
            }
            ViewChild::If(flow) => {
                out.push_str("If { cond=");
                write_string(&flow.cond, out);
                out.push_str(" then { ");
                write_node(&flow.then_node, out);
                out.push_str(" }");
                if let Some(node) = &flow.else_node {
                    out.push_str(" else { ");
                    write_node(node, out);
                    out.push_str(" }");
                }
                out.push('}');
            }
            ViewChild::For(flow) => {
                out.push_str("For { item=");
                write_string(&flow.item, out);
                out.push_str(" each=");
                write_string(&flow.each, out);
                out.push_str(" key_expr=");
                write_string(&flow.key_expr, out);
                out.push_str(" body { ");
                write_node(&flow.body, out);
                out.push_str(" } }");
            }
        }
    }
    out.push('}');
}

fn write_string(value: &str, out: &mut String) {
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{{{:X}}}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Str(text) => write_string(text, out),
        Value::Num(number) => out.push_str(&number.to_string()),
        Value::Color(rgb, alpha) => {
            let rgb = *rgb;
            if (*alpha - 1.0).abs() <= f32::EPSILON {
                out.push_str(&format!("#{rgb:06X}"));
            } else {
                let byte = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
                out.push_str(&format!("#{rgb:06X}{byte:02X}"));
            }
        }
        Value::Token(name) => {
            out.push_str("token(");
            out.push_str(name);
            out.push(')');
        }
        Value::Bind(path) => {
            out.push_str("bind(");
            out.push_str(path);
            out.push(')');
        }
        Value::Action(path) => {
            out.push_str("action(");
            if is_plain_path(path) {
                out.push_str(path);
            } else {
                write_string(path, out);
            }
            out.push(')');
        }
        Value::EditorRef(path) => {
            out.push_str("ref(");
            out.push_str(path);
            out.push(')');
        }
        Value::Expr(source) => {
            out.push_str("expr(");
            write_string(source, out);
            out.push(')');
        }
    }
}

fn is_plain_path(path: &str) -> bool {
    let mut segments = path.split('.');
    let valid_segment = |segment: &str| {
        !segment.is_empty()
            && segment
                .chars()
                .next()
                .is_some_and(|character| character.is_alphabetic() || character == '_')
            && segment
                .chars()
                .all(|character| character.is_alphanumeric() || character == '_')
    };
    segments.next().is_some_and(valid_segment) && segments.all(valid_segment)
}

/// Decodifica una vista producida por [`encode`].
///
/// # Errors
/// Devuelve [`IrError`] si la entrada no respeta el formato, usa un kind o una
/// prop desconocida, repite una `key` o asigna un valor de tipo incorrecto.
pub fn decode(text: &str) -> Result<ViewNode, IrError> {
    let mut parser = Decoder {
        input: text.chars().peekable(),
    };
    let node = parser.parse_node()?;
    parser.skip_ws();
    if let Some(c) = parser.peek() {
        return Err(IrError::UnexpectedToken(c.to_string()));
    }
    let mut keys = HashSet::new();
    check_unique_keys(&node, &mut keys)?;
    Ok(node)
}

fn check_unique_keys(node: &ViewNode, keys: &mut HashSet<String>) -> Result<(), IrError> {
    if !keys.insert(node.key.clone()) {
        return Err(IrError::DuplicateKey(node.key.clone()));
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => check_unique_keys(child, keys)?,
            ViewChild::Component { key, .. } => {
                if !keys.insert(key.clone()) {
                    return Err(IrError::DuplicateKey(key.clone()));
                }
            }
            // Keys inside different runtime instances/branches are local to
            // their block; validate each template in its own namespace.
            ViewChild::If(flow) => {
                if flow.cond.trim().is_empty() {
                    return Err(IrError::InvalidValue {
                        prop: "cond".to_string(),
                        message: "una expresión no vacía".to_string(),
                    });
                }
                check_unique_keys(&flow.then_node, &mut HashSet::new())?;
                if let Some(node) = &flow.else_node {
                    check_unique_keys(node, &mut HashSet::new())?;
                }
            }
            ViewChild::For(flow) => {
                if !valid_identifier(&flow.item) {
                    return Err(IrError::InvalidValue {
                        prop: "item".to_string(),
                        message: "un identificador Rust".to_string(),
                    });
                }
                if !valid_route(&flow.each) {
                    return Err(IrError::InvalidValue {
                        prop: "each".to_string(),
                        message: "una ruta de campo (a.b.c)".to_string(),
                    });
                }
                if flow.key_expr.trim().is_empty() {
                    return Err(IrError::InvalidValue {
                        prop: "key_expr".to_string(),
                        message: "una expresión Rust".to_string(),
                    });
                }
                check_unique_keys(&flow.body, &mut HashSet::new())?;
            }
        }
    }
    Ok(())
}

fn valid_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn valid_route(value: &str) -> bool {
    !value.is_empty() && value.split('.').all(valid_identifier)
}

struct Decoder<'a> {
    input: std::iter::Peekable<std::str::Chars<'a>>,
}

impl Decoder<'_> {
    fn peek(&mut self) -> Option<char> {
        self.input.peek().copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|c| c.is_whitespace()) {
            self.input.next();
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), IrError> {
        match self.input.next() {
            Some(c) if c == expected => Ok(()),
            Some(c) => Err(IrError::UnexpectedToken(c.to_string())),
            None => Err(IrError::UnexpectedEnd),
        }
    }

    fn parse_ident(&mut self) -> Result<String, IrError> {
        let first = self.peek().ok_or(IrError::UnexpectedEnd)?;
        if !(first.is_alphabetic() || first == '_') {
            return Err(IrError::UnexpectedToken(first.to_string()));
        }
        self.input.next();
        let mut name = String::new();
        name.push(first);
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' {
                name.push(c);
                self.input.next();
            } else {
                break;
            }
        }
        Ok(name)
    }

    fn parse_string(&mut self) -> Result<String, IrError> {
        self.expect('"')?;
        let mut value = String::new();
        loop {
            let c = self.input.next().ok_or(IrError::UnexpectedEnd)?;
            match c {
                '"' => break,
                '\\' => {
                    let escape = self.input.next().ok_or(IrError::UnexpectedEnd)?;
                    match escape {
                        '\\' => value.push('\\'),
                        '"' => value.push('"'),
                        '\'' => value.push('\''),
                        'n' => value.push('\n'),
                        'r' => value.push('\r'),
                        't' => value.push('\t'),
                        'u' => {
                            self.expect('{')?;
                            let mut hex = String::new();
                            loop {
                                match self.input.next().ok_or(IrError::UnexpectedEnd)? {
                                    '}' => break,
                                    c => hex.push(c),
                                }
                            }
                            let code = u32::from_str_radix(&hex, 16).map_err(|_| {
                                IrError::InvalidString(format!(
                                    "escape unicode inválido \\u{{{hex}}}"
                                ))
                            })?;
                            let decoded = char::from_u32(code).ok_or_else(|| {
                                IrError::InvalidString(format!("escalar unicode inválido {code}"))
                            })?;
                            value.push(decoded);
                        }
                        other => {
                            return Err(IrError::InvalidString(format!(
                                "escape desconocido \\{other}"
                            )));
                        }
                    }
                }
                c => value.push(c),
            }
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<f64, IrError> {
        let mut token = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E') {
                token.push(c);
                self.input.next();
            } else {
                break;
            }
        }
        let number: f64 = token.parse().map_err(|_| IrError::InvalidValue {
            prop: "número".to_string(),
            message: "un número entero o decimal".to_string(),
        })?;
        if !number.is_finite() {
            return Err(IrError::InvalidValue {
                prop: "número".to_string(),
                message: "un número finito".to_string(),
            });
        }
        Ok(number)
    }

    fn parse_color(&mut self) -> Result<(u32, f32), IrError> {
        self.expect('#')?;
        let mut hex = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_hexdigit() {
                hex.push(c);
                self.input.next();
            } else {
                break;
            }
        }
        let invalid = || IrError::InvalidValue {
            prop: "color".to_string(),
            message: "un color #RRGGBB o #RRGGBBAA".to_string(),
        };
        match hex.len() {
            6 => {
                let rgb = u32::from_str_radix(&hex, 16).map_err(|_| invalid())?;
                Ok((rgb, 1.0))
            }
            8 => {
                let rgb = u32::from_str_radix(&hex[..6], 16).map_err(|_| invalid())?;
                let alpha = u32::from_str_radix(&hex[6..], 16).map_err(|_| invalid())?;
                Ok((rgb, alpha as f32 / 255.0))
            }
            _ => Err(invalid()),
        }
    }

    fn parse_path(&mut self) -> Result<String, IrError> {
        self.expect('(')?;
        let mut raw = String::new();
        loop {
            match self.input.next().ok_or(IrError::UnexpectedEnd)? {
                ')' => break,
                c => raw.push(c),
            }
        }
        let path: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
        let valid = !path.is_empty()
            && path.split('.').all(|segment| {
                segment
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                    && segment.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
        if !valid {
            return Err(IrError::InvalidValue {
                prop: "ruta".to_string(),
                message: "una ruta de campo (a.b.c)".to_string(),
            });
        }
        Ok(path)
    }

    fn parse_action(&mut self) -> Result<String, IrError> {
        self.expect('(')?;
        let action = if self.peek() == Some('"') {
            let action = self.parse_string()?;
            self.expect(')')?;
            action
        } else {
            // Compatibilidad con IR histórica: action(model.method).
            let mut raw = String::new();
            loop {
                match self.input.next().ok_or(IrError::UnexpectedEnd)? {
                    ')' => break,
                    c => raw.push(c),
                }
            }
            raw.chars().filter(|c| !c.is_whitespace()).collect()
        };
        if action.is_empty() {
            return Err(IrError::InvalidValue {
                prop: "action".to_string(),
                message: "una ruta o llamada de método no vacía".to_string(),
            });
        }
        Ok(action)
    }

    fn parse_value(&mut self) -> Result<Value, IrError> {
        match self.peek().ok_or(IrError::UnexpectedEnd)? {
            '"' => Ok(Value::Str(self.parse_string()?)),
            '#' => {
                let (rgb, alpha) = self.parse_color()?;
                Ok(Value::Color(rgb, alpha))
            }
            c if c == '-' || c.is_ascii_digit() => Ok(Value::Num(self.parse_number()?)),
            c if c.is_alphabetic() || c == '_' => {
                let name = self.parse_ident()?;
                match name.as_str() {
                    "true" => Ok(Value::Bool(true)),
                    "false" => Ok(Value::Bool(false)),
                    "bind" => Ok(Value::Bind(self.parse_path()?)),
                    "action" => Ok(Value::Action(self.parse_action()?)),
                    "ref" => Ok(Value::EditorRef(self.parse_path()?)),
                    "token" => {
                        let token = self.parse_path()?;
                        if token_type(&token).is_none() {
                            return Err(IrError::InvalidValue {
                                prop: "token".to_string(),
                                message: format!("un token de tema conocido (no `{token}`)"),
                            });
                        }
                        Ok(Value::Token(token))
                    }
                    "expr" => {
                        self.expect('(')?;
                        let source = self.parse_string()?;
                        self.expect(')')?;
                        Ok(Value::Expr(source))
                    }
                    _ => Err(IrError::InvalidValue {
                        prop: "valor".to_string(),
                        message: "un string, un número, bind(...), action(...) o ref(...)"
                            .to_string(),
                    }),
                }
            }
            c => Err(IrError::UnexpectedToken(c.to_string())),
        }
    }

    fn parse_node(&mut self) -> Result<ViewNode, IrError> {
        self.skip_ws();
        let kind_name = self.parse_ident()?;
        let kind = Kind::parse(&kind_name).ok_or(IrError::UnknownKind(kind_name))?;
        self.parse_body(kind)
    }

    fn parse_component_body(&mut self) -> Result<(String, Vec<(String, Value)>), IrError> {
        self.expect('{')?;
        let mut key = None;
        let mut props = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == Some('}') {
                self.input.next();
                break;
            }
            let name = self.parse_ident()?;
            self.skip_ws();
            self.expect('=')?;
            let value = self.parse_value()?;
            if name == "key" {
                if let Value::Str(value) = value {
                    key = Some(value);
                } else {
                    return Err(IrError::InvalidValue {
                        prop: "key".into(),
                        message: "un string".into(),
                    });
                }
            } else {
                props.push((name, value));
            }
        }
        Ok((key.ok_or(IrError::MissingKey)?, props))
    }

    /// Parsea el cuerpo `{ key="..." props hijo... }` de un nodo cuyo kind ya
    /// se consumió. El cuerpo siempre va entre llaves, así que el límite entre
    /// hermanos no depende de los espacios ni de los saltos de línea.
    fn parse_body(&mut self, kind: Kind) -> Result<ViewNode, IrError> {
        self.skip_ws();
        self.expect('{')?;
        let mut key: Option<String> = None;
        let mut props = Vec::new();
        let mut children = Vec::new();
        let mut seen_children = false;
        loop {
            self.skip_ws();
            match self.peek() {
                None => return Err(IrError::UnexpectedEnd),
                Some('}') => {
                    self.input.next();
                    break;
                }
                Some(_) => {
                    let name = self.parse_ident()?;
                    if kind.accepts_children() && matches!(name.as_str(), "If" | "For") {
                        children.push(if name == "If" {
                            ViewChild::If(self.parse_if_flow()?)
                        } else {
                            ViewChild::For(self.parse_for_flow()?)
                        });
                        seen_children = true;
                        continue;
                    }
                    self.skip_ws();
                    match self.peek() {
                        Some('=') => {
                            if seen_children {
                                return Err(IrError::PropAfterChildren(name));
                            }
                            self.input.next();
                            self.skip_ws();
                            if name == "key" {
                                let value = self.parse_string()?;
                                if key.replace(value).is_some() {
                                    return Err(IrError::UnexpectedToken(
                                        "key duplicada".to_string(),
                                    ));
                                }
                            } else {
                                let prop = PropName::parse(&name)
                                    .ok_or_else(|| IrError::UnknownProp(name.clone()))?;
                                let value = self.parse_value()?;
                                validate_value(kind, prop, &value)?;
                                props.push((prop, value));
                            }
                        }
                        Some('{') => {
                            if !kind.accepts_children() {
                                return Err(IrError::ChildrenNotAllowed {
                                    kind: kind.as_str(),
                                });
                            }
                            if let Some(child_kind) = Kind::parse(&name) {
                                children.push(ViewChild::Node(self.parse_body(child_kind)?));
                            } else {
                                let (key, props) = self.parse_component_body()?;
                                #[cfg(feature = "parse")]
                                let prop_spans =
                                    vec![ViewSpan(proc_macro2::Span::call_site()); props.len()];
                                children.push(ViewChild::Component {
                                    name,
                                    key,
                                    props,
                                    #[cfg(feature = "parse")]
                                    span: ViewSpan(proc_macro2::Span::call_site()),
                                    #[cfg(feature = "parse")]
                                    prop_spans,
                                });
                            }
                            seen_children = true;
                        }
                        Some(other) => {
                            return Err(IrError::UnexpectedToken(other.to_string()));
                        }
                        None => return Err(IrError::UnexpectedEnd),
                    }
                }
            }
        }
        let key = key.ok_or(IrError::MissingKey)?;
        Ok(ViewNode {
            kind,
            key,
            props,
            children,
        })
    }

    fn expect_name(&mut self, expected: &str) -> Result<(), IrError> {
        let found = self.parse_ident()?;
        if found == expected {
            Ok(())
        } else {
            Err(IrError::UnexpectedToken(found))
        }
    }

    fn parse_named_string(&mut self, name: &str) -> Result<String, IrError> {
        self.skip_ws();
        self.expect_name(name)?;
        self.skip_ws();
        self.expect('=')?;
        self.skip_ws();
        self.parse_string()
    }

    fn parse_node_block(&mut self) -> Result<ViewNode, IrError> {
        self.skip_ws();
        self.expect('{')?;
        let node = self.parse_node()?;
        self.skip_ws();
        self.expect('}')?;
        Ok(node)
    }

    fn parse_if_flow(&mut self) -> Result<IfNode, IrError> {
        self.skip_ws();
        self.expect('{')?;
        let cond = self.parse_named_string("cond")?;
        self.skip_ws();
        self.expect_name("then")?;
        let then_node = Box::new(self.parse_node_block()?);
        self.skip_ws();
        let else_node = if self.peek() == Some('e') {
            self.expect_name("else")?;
            Some(Box::new(self.parse_node_block()?))
        } else {
            None
        };
        self.skip_ws();
        self.expect('}')?;
        Ok(IfNode {
            cond,
            then_node,
            else_node,
        })
    }

    fn parse_for_flow(&mut self) -> Result<ForNode, IrError> {
        self.skip_ws();
        self.expect('{')?;
        let item = self.parse_named_string("item")?;
        let each = self.parse_named_string("each")?;
        let key_expr = self.parse_named_string("key_expr")?;
        self.skip_ws();
        self.expect_name("body")?;
        let body = Box::new(self.parse_node_block()?);
        self.skip_ws();
        self.expect('}')?;
        Ok(ForNode {
            item,
            each,
            key_expr,
            body,
        })
    }
}

fn validate_value(kind: Kind, prop: PropName, value: &Value) -> Result<(), IrError> {
    if !kind.allows(prop) {
        return Err(IrError::PropNotAllowed {
            kind: kind.as_str(),
            prop: prop.as_str().to_string(),
        });
    }
    // La política debe conocerse sin ejecutar la app: solo literales.
    if matches!(
        prop,
        PropName::Secure | PropName::Sensitive | PropName::Restore | PropName::RestoreFocus
    ) && !matches!(value, Value::Bool(_))
    {
        return Err(IrError::InvalidValue {
            prop: prop.as_str().to_string(),
            message: "true o false".to_string(),
        });
    }
    if matches!(value, Value::Expr(_)) {
        if matches!(prop, PropName::CaretColor | PropName::FocusBorderColor)
            || prop == PropName::Checked && kind != Kind::Checkbox
            || prop == PropName::Value
        {
            return Err(IrError::InvalidValue {
                prop: prop.as_str().to_string(),
                message: if matches!(prop, PropName::CaretColor | PropName::FocusBorderColor) {
                    "no soportada: no hay una primitiva de edición expuesta".to_string()
                } else {
                    "bind(<ruta>)".to_string()
                },
            });
        }
        return Ok(());
    }
    let invalid = |message: &str| IrError::InvalidValue {
        prop: prop.as_str().to_string(),
        message: message.to_string(),
    };
    if let Value::Token(name) = value {
        let Some(actual) = token_type(name) else {
            return Err(invalid(&format!(
                "un token de tema conocido; `{name}` no existe"
            )));
        };
        let Some(expected) = token_type_for_prop(kind, prop) else {
            return Err(invalid(
                "un valor literal; esta prop no admite tokens de tema",
            ));
        };
        if actual != expected {
            return Err(invalid(&format!(
                "un token de {}, pero `{name}` es de tipo {}",
                expected.as_str(),
                actual.as_str()
            )));
        }
        return Ok(());
    }
    if matches!(prop, PropName::CaretColor | PropName::FocusBorderColor) {
        return Err(invalid(
            "no soportada: no hay una primitiva de edición expuesta",
        ));
    }
    match prop {
        PropName::MaxLines => match value {
            Value::Num(value) if value.is_finite() && *value >= 1.0 && value.fract() == 0.0 => {}
            _ => return Err(invalid("un entero positivo")),
        },
        PropName::Padding
        | PropName::Margin
        | PropName::Gap
        | PropName::Radius
        | PropName::FontSize
        | PropName::LineHeight
        | PropName::Border
        | PropName::Opacity
        | PropName::Grow
        | PropName::Shrink => {
            if !matches!(value, Value::Num(_)) {
                return Err(invalid("un número"));
            }
        }
        PropName::Width
        | PropName::Height
        | PropName::MinWidth
        | PropName::MaxWidth
        | PropName::MinHeight
        | PropName::MaxHeight => match value {
            Value::Num(_) => {}
            Value::Str(value) if value == "100%" || value == "auto" => {}
            _ => return Err(invalid("número, \"100%\" o \"auto\"")),
        },
        PropName::Align => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "start" | "center" | "end" | "stretch"))
            {
                return Err(invalid("\"start\", \"center\", \"end\" o \"stretch\""));
            }
        }
        PropName::Justify => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "start" | "center" | "end" | "between"))
            {
                return Err(invalid("\"start\", \"center\", \"end\" o \"between\""));
            }
        }
        PropName::Weight => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "regular" | "normal" | "bold"))
            {
                return Err(invalid("\"normal\", \"regular\" o \"bold\""));
            }
        }
        PropName::TextAlign => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "start" | "center" | "end")) {
                return Err(invalid("\"start\", \"center\" o \"end\""));
            }
        }
        PropName::ImeAction => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "enter" | "done" | "next")) {
                return Err(invalid("\"enter\", \"done\" o \"next\""));
            }
        }
        PropName::AlignSelf => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "start" | "center" | "end" | "stretch" | "auto"))
            {
                return Err(invalid(
                    "\"auto\", \"start\", \"center\", \"end\" o \"stretch\"",
                ));
            }
        }
        PropName::Wrap => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "wrap" | "nowrap")) {
                return Err(invalid("\"wrap\" o \"nowrap\""));
            }
        }
        PropName::Direction => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "vertical" | "horizontal")) {
                return Err(invalid("\"vertical\" o \"horizontal\""));
            }
        }
        PropName::Fit => {
            if !matches!(value, Value::Str(v) if matches!(v.as_str(), "contain" | "cover" | "fill" | "none"))
            {
                return Err(invalid("\"contain\", \"cover\", \"fill\" o \"none\""));
            }
        }
        PropName::Src => match (kind, value) {
            (Kind::Image, Value::Str(_) | Value::Expr(_)) => {}
            _ => return Err(invalid("ruta string o expresión Rust")),
        },
        PropName::Placeholder if kind == Kind::Image => {
            if !matches!(value, Value::Color(..)) {
                return Err(invalid("un color #RRGGBB o #RRGGBBAA"));
            }
        }
        PropName::Placeholder | PropName::Label | PropName::A11yLabel | PropName::Alt => {
            if !matches!(value, Value::Str(_)) {
                return Err(invalid("un string"));
            }
        }
        PropName::Checked if kind == Kind::Switch => {
            if !matches!(value, Value::Bind(_)) {
                return Err(invalid("bind(<ruta>)"));
            }
        }
        PropName::Checked if kind == Kind::Checkbox => {
            if !matches!(value, Value::Bind(_) | Value::Expr(_)) {
                return Err(invalid("un booleano o bind(<ruta>)"));
            }
        }
        PropName::Value if kind == Kind::Slider => {
            if !matches!(value, Value::Bind(_)) {
                return Err(invalid("bind(<ruta>)"));
            }
        }
        PropName::Min | PropName::Max | PropName::Step if kind == Kind::Slider => {
            if !matches!(value, Value::Num(_)) {
                return Err(invalid("un número"));
            }
        }
        PropName::Background
        | PropName::Color
        | PropName::BorderColor
        | PropName::PlaceholderColor
        | PropName::CaretColor
        | PropName::FocusBorderColor
        | PropName::CheckColor => {
            if !matches!(value, Value::Color(..)) {
                return Err(invalid("un color #RRGGBB o #RRGGBBAA"));
            }
        }
        PropName::OnClick
        | PropName::OnBack
        | PropName::OnSubmit
        | PropName::OnEnter
        | PropName::OnBackspaceAtStart
        | PropName::OnChange => {
            if !matches!(value, Value::Action(_)) {
                return Err(invalid("action(<ruta>)"));
            }
        }
        PropName::EditorRef => {
            if !matches!(value, Value::EditorRef(_)) {
                return Err(invalid("ref(<ruta>)"));
            }
        }
        // Validado arriba, antes de aceptar expresiones.
        PropName::Secure | PropName::Sensitive | PropName::Restore | PropName::RestoreFocus => {}
        PropName::Text => match value {
            Value::Str(_) => {}
            Value::Bind(_) if matches!(kind, Kind::Text | Kind::TextField | Kind::TextArea) => {}
            Value::Bind(_) => return Err(invalid("un string o bind(<ruta>)")),
            _ => return Err(invalid("un string o bind(<ruta>)")),
        },
        PropName::Checked | PropName::Value => {
            return Err(invalid("bind(<ruta>)"));
        }
        PropName::Min | PropName::Max | PropName::Step => {
            return Err(invalid("un número"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(key: &str, value: &str) -> ViewNode {
        ViewNode {
            kind: Kind::Text,
            key: key.to_string(),
            props: vec![(PropName::Text, Value::Str(value.to_string()))],
            children: Vec::new(),
        }
    }

    fn sample() -> ViewNode {
        ViewNode {
            kind: Kind::Column,
            key: "tarjeta".to_string(),
            props: vec![
                (PropName::Padding, Value::Num(20.0)),
                (PropName::Gap, Value::Num(8.0)),
                (PropName::Background, Value::Color(0x1E_26_38, 1.0)),
                (PropName::Radius, Value::Num(16.0)),
            ],
            children: vec![
                ViewChild::Node(ViewNode {
                    kind: Kind::Text,
                    key: "saludo".to_string(),
                    props: vec![
                        (PropName::Text, Value::Bind("modelo.mensaje".to_string())),
                        (PropName::FontSize, Value::Num(16.0)),
                        (PropName::Color, Value::Color(0xE8_E8_F0, 1.0)),
                    ],
                    children: Vec::new(),
                }),
                ViewChild::Node(ViewNode {
                    kind: Kind::Button,
                    key: "saludar".to_string(),
                    props: vec![
                        (PropName::Text, Value::Str("Saludar".to_string())),
                        (
                            PropName::OnClick,
                            Value::Action("modelo.saludar".to_string()),
                        ),
                    ],
                    children: Vec::new(),
                }),
            ],
        }
    }

    #[test]
    fn round_trip_preserves_the_sample() {
        let node = sample();
        let decoded = decode(&encode(&node)).expect("IR válida");
        assert_eq!(decoded, node);
    }

    #[test]
    fn round_trip_preserves_theme_tokens_and_checks_prop_type() {
        let node = ViewNode {
            kind: Kind::Column,
            key: "root".into(),
            props: vec![
                (PropName::Padding, Value::Token("space_lg".into())),
                (PropName::Radius, Value::Token("radius_md".into())),
                (PropName::Background, Value::Token("surface".into())),
            ],
            children: Vec::new(),
        };
        assert_eq!(
            encode(&node),
            r#"Column { key="root" padding=token(space_lg) radius=token(radius_md) background=token(surface)}"#
        );
        assert_eq!(decode(&encode(&node)).unwrap(), node);

        let error = decode(r#"Column { key="root" padding=token(primary) }"#)
            .expect_err("un token de color no sirve como espaciado");
        assert!(
            error
                .to_string()
                .contains("un token de espaciado, pero `primary` es de tipo color"),
            "{error}"
        );
        let unknown = decode(r#"Text { key="t" text="x" color=token(missing) }"#)
            .expect_err("token inexistente");
        assert!(unknown.to_string().contains("no `missing`"));
    }

    #[test]
    fn round_trip_escapes_quotes_newlines_and_unicode() {
        let node = ViewNode {
            kind: Kind::Row,
            key: "fila \"principal\"\n🙂".to_string(),
            props: vec![
                (
                    PropName::Background,
                    Value::Color(0xAB_CD_EF, 128.0 / 255.0),
                ),
                (PropName::Padding, Value::Num(-4.5)),
            ],
            children: vec![ViewChild::Node(text(
                "texto",
                "comillas \"dobles\", barra \\ y salto\ncon tabulador\tfinal🙂",
            ))],
        };
        let decoded = decode(&encode(&node)).expect("IR con escapes");
        assert_eq!(decoded, node);
    }

    #[test]
    fn every_kind_round_trips() {
        for (kind, prop, value) in [
            (Kind::Column, PropName::Gap, Value::Num(1.0)),
            (Kind::Row, PropName::Radius, Value::Num(2.0)),
            (Kind::Text, PropName::Text, Value::Str("x".to_string())),
            (Kind::Button, PropName::Text, Value::Str("y".to_string())),
        ] {
            let node = ViewNode {
                kind,
                key: kind.as_str().to_lowercase(),
                props: vec![(prop, value)],
                children: Vec::new(),
            };
            let decoded = decode(&encode(&node)).expect("kind válido");
            assert_eq!(decoded.kind, kind);
        }
    }

    #[test]
    fn decode_rejects_duplicate_keys() {
        let source = "Column { key=\"a\" Text { key=\"a\" text=\"x\" } }";
        let error = decode(source).expect_err("key repetida");
        assert_eq!(error, IrError::DuplicateKey("a".to_string()));
    }

    #[test]
    fn decode_rejects_unknown_kind() {
        let error = decode("Div { key=\"a\" }").expect_err("kind desconocido");
        assert!(error.to_string().contains("kind desconocido `Div`"));
    }

    #[test]
    fn decode_rejects_prop_not_allowed() {
        let error = decode("Text { key=\"a\" text=\"x\" gap=4 }").expect_err("prop inválida");
        assert!(
            error
                .to_string()
                .contains("prop `gap` no permitida en Text")
        );
    }

    #[test]
    fn decode_rejects_missing_key() {
        let error = decode("Text { text=\"x\" }").expect_err("sin key");
        assert_eq!(error, IrError::MissingKey);
    }

    #[test]
    fn decode_rejects_invalid_color() {
        let error = decode("Column { key=\"a\" background=\"#12\" }")
            .expect_err("color inválido (falta #)");
        assert!(error.to_string().contains("valor inválido"));
    }

    #[test]
    fn decode_rejects_children_on_text() {
        let error = decode("Text { key=\"a\" text=\"x\" Text { key=\"b\" text=\"y\" } }")
            .expect_err("Text no admite hijos");
        assert_eq!(error, IrError::ChildrenNotAllowed { kind: "Text" });
    }

    #[test]
    fn decode_rejects_bind_on_button() {
        let error =
            decode("Button { key=\"a\" text=bind(modelo.x) }").expect_err("bind fuera de Text");
        assert!(error.to_string().contains("string"));
    }

    #[test]
    fn scroll_round_trips_and_direction_is_a_diffable_container_prop() {
        let before = decode(
            "Scroll { key=\"s\" height=200 direction=\"vertical\" Text { key=\"line\" text=\"x\" } }",
        )
        .unwrap();
        let encoded = encode(&before);
        assert_eq!(decode(&encoded).unwrap(), before);
        let after = decode(
            "Scroll { key=\"s\" height=200 direction=\"horizontal\" Text { key=\"line\" text=\"x\" } }",
        )
        .unwrap();
        let changes = crate::diff(&before, &after);
        assert_eq!(changes.changed_props.len(), 1);
        assert_eq!(
            changes.changed_props[0].props,
            vec![(
                PropName::Direction,
                Some(Value::Str("horizontal".to_owned()))
            )]
        );
    }
}
