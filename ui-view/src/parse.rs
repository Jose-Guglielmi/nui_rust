//! Parser de la sintaxis declarativa `view!` hacia la IR de [`crate::ir`].
//!
//! Solo se compila con la feature `parse` (depende de `syn` y
//! `proc-macro2`). El parser valida el contrato completo de la vista:
//! una raíz, `key` obligatoria y única en todo el árbol, props conocidas y
//! permitidas por kind, valores del tipo correcto, hijos solo en `Column`/`Row`
//! y `bind`/`action` únicamente donde corresponden.

use std::collections::HashSet;

use proc_macro2::TokenStream;
use syn::parse::ParseStream;
use syn::spanned::Spanned;
use syn::{Expr, Ident, Lit, LitBool, LitStr, Token, braced, parenthesized};

use crate::ir::{
    ForNode, IfNode, Kind, PropName, Value, ViewChild, ViewNode, ViewSpan, token_type,
    token_type_for_prop,
};

/// Parsea una vista completa (`Column { ... }`, etc.) desde `tokens`.
///
/// # Errors
/// Devuelve un [`syn::Error`] con el span del token culpable para cualquier
/// violación de la sintaxis o de las reglas semánticas de la vista.
pub fn parse_view(tokens: TokenStream) -> Result<ViewNode, syn::Error> {
    syn::parse::Parser::parse2(parse_root, tokens)
}

/// Entrada del parser: crea el registro de `key`s de ESTA vista, exige una
/// única raíz y delega el resto a [`parse_node`].
fn parse_root(input: ParseStream<'_>) -> Result<ViewNode, syn::Error> {
    let mut keys = HashSet::new();
    let node = parse_node(input, &mut keys)?;
    if !input.is_empty() {
        return Err(syn::Error::new(
            input.span(),
            "se esperaba una sola raíz en la vista",
        ));
    }
    reject_nested_on_back(&node, true)?;
    Ok(node)
}

fn reject_nested_on_back(node: &ViewNode, is_root: bool) -> Result<(), syn::Error> {
    if !is_root && node.props.iter().any(|(prop, _)| *prop == PropName::OnBack) {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "`on_back` solo se admite en el contenedor raíz de la vista",
        ));
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => reject_nested_on_back(child, false)?,
            ViewChild::If(flow) => {
                reject_nested_on_back(&flow.then_node, false)?;
                if let Some(other) = &flow.else_node {
                    reject_nested_on_back(other, false)?;
                }
            }
            ViewChild::For(flow) => reject_nested_on_back(&flow.body, false)?,
            ViewChild::Component { .. } => {}
        }
    }
    Ok(())
}

fn kind_from_ident(ident: &Ident) -> Result<Kind, syn::Error> {
    let name = ident.to_string();
    Kind::parse(&name)
        .ok_or_else(|| syn::Error::new(ident.span(), format!("kind desconocido `{name}`")))
}

fn parse_node(input: ParseStream<'_>, keys: &mut HashSet<String>) -> Result<ViewNode, syn::Error> {
    let kind_ident: Ident = input.parse()?;
    let kind = kind_from_ident(&kind_ident)?;
    let content;
    braced!(content in input);
    parse_body(kind, kind_ident.span(), &content, keys)
}

fn parse_body(
    kind: Kind,
    kind_span: proc_macro2::Span,
    content: ParseStream<'_>,
    keys: &mut HashSet<String>,
) -> Result<ViewNode, syn::Error> {
    let mut key: Option<String> = None;
    let mut props = Vec::new();
    let mut children = Vec::new();
    let mut children_started = false;

    while !content.is_empty() {
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
            continue;
        }
        if content.peek(Token![if]) {
            let token = content.parse::<Token![if]>()?;
            children.push(ViewChild::If(parse_if(content, token.span)?));
            children_started = true;
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
            continue;
        }
        if content.peek(Token![for]) {
            let token = content.parse::<Token![for]>()?;
            children.push(ViewChild::For(parse_for(content, token.span)?));
            children_started = true;
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
            continue;
        }
        let name: Ident = content.parse()?;
        let name_text = name.to_string();

        if content.peek(Token![:]) {
            if children_started {
                return Err(syn::Error::new(
                    name.span(),
                    "las props deben ir antes de los hijos",
                ));
            }
            content.parse::<Token![:]>()?;
            if name_text == "key" {
                let literal: LitStr = content.parse().map_err(|error: syn::Error| {
                    syn::Error::new(error.span(), "la prop `key` debe ser un string")
                })?;
                let value = literal.value();
                if key.is_some() {
                    return Err(syn::Error::new(
                        literal.span(),
                        format!("key duplicada en el mismo nodo: {value:?}"),
                    ));
                }
                if !keys.insert(value.clone()) {
                    return Err(syn::Error::new(
                        literal.span(),
                        format!("key duplicada en la vista: {value:?}"),
                    ));
                }
                key = Some(value);
            } else {
                let prop = PropName::parse(&name_text).ok_or_else(|| {
                    syn::Error::new(name.span(), format!("prop desconocida `{name_text}`"))
                })?;
                if !kind.allows(prop) {
                    return Err(syn::Error::new(
                        name.span(),
                        format!("prop `{name_text}` no permitida en {}", kind.as_str()),
                    ));
                }
                if matches!(prop, PropName::CaretColor | PropName::FocusBorderColor) {
                    return Err(syn::Error::new(
                        name.span(),
                        format!(
                            "prop `{name_text}` no soportada: el motor no expone una API de estilo estable para este editor"
                        ),
                    ));
                }
                let value = parse_value(kind, prop, content)?;
                props.push((prop, value));
            }
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        } else if content.peek(syn::token::Brace) {
            if !kind.accepts_children() {
                return Err(syn::Error::new(
                    name.span(),
                    format!("{} no admite hijos", kind.as_str()),
                ));
            }
            let inner;
            braced!(inner in content);
            if let Some(child_kind) = Kind::parse(&name_text) {
                children.push(ViewChild::Node(parse_body(
                    child_kind,
                    name.span(),
                    &inner,
                    keys,
                )?));
            } else {
                let (component_key, component_props, component_prop_spans) =
                    parse_component_props(&inner)?;
                if !keys.insert(component_key.clone()) {
                    return Err(syn::Error::new(
                        name.span(),
                        format!("key duplicada en la vista: {component_key:?}"),
                    ));
                }
                children.push(ViewChild::Component {
                    name: name_text,
                    key: component_key,
                    props: component_props,
                    span: ViewSpan(name.span()),
                    prop_spans: component_prop_spans,
                });
            }
            children_started = true;
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        } else {
            return Err(syn::Error::new(
                name.span(),
                "se esperaba `:` o `{` después del nombre",
            ));
        }
    }

    let key = key.ok_or_else(|| syn::Error::new(kind_span, "falta la prop `key`"))?;
    if matches!(kind, Kind::Text | Kind::Button)
        && !props.iter().any(|(prop, _)| *prop == PropName::Text)
    {
        return Err(syn::Error::new(
            kind_span,
            format!("falta la prop `text` en {}", kind.as_str()),
        ));
    }
    if kind == Kind::Checkbox && !props.iter().any(|(prop, _)| *prop == PropName::Label) {
        return Err(syn::Error::new(kind_span, "Checkbox requiere `label`"));
    }
    if kind == Kind::Switch {
        if !props.iter().any(|(prop, _)| *prop == PropName::Label) {
            return Err(syn::Error::new(kind_span, "Switch requiere `label`"));
        }
        if !props.iter().any(|(prop, _)| *prop == PropName::Checked) {
            return Err(syn::Error::new(
                kind_span,
                "Switch requiere `checked: bind(...)`",
            ));
        }
    }
    if kind == Kind::Slider {
        for (prop, name) in [
            (PropName::Value, "value: bind(...)"),
            (PropName::Min, "min"),
            (PropName::Max, "max"),
        ] {
            if !props.iter().any(|(found, _)| *found == prop) {
                return Err(syn::Error::new(
                    kind_span,
                    format!("Slider requiere `{name}`"),
                ));
            }
        }
        if !props.iter().any(|(prop, _)| *prop == PropName::Label)
            && !props.iter().any(|(prop, _)| *prop == PropName::A11yLabel)
        {
            return Err(syn::Error::new(
                kind_span,
                "Slider requiere `label` o `a11y_label`",
            ));
        }
    }
    if kind == Kind::Image && !props.iter().any(|(prop, _)| *prop == PropName::Src) {
        return Err(syn::Error::new(kind_span, "Image requiere `src`"));
    }

    Ok(ViewNode {
        kind,
        key,
        props,
        children,
    })
}

type ParsedComponentProps = (String, Vec<(String, Value)>, Vec<ViewSpan>);

fn parse_component_props(input: ParseStream<'_>) -> Result<ParsedComponentProps, syn::Error> {
    let mut key = None;
    let mut props = Vec::new();
    let mut prop_spans = Vec::new();
    while !input.is_empty() {
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            continue;
        }
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        if name == "key" {
            let literal: LitStr = input
                .parse()
                .map_err(|e: syn::Error| syn::Error::new(e.span(), "`key` debe ser un string"))?;
            if key.replace(literal.value()).is_some() {
                return Err(syn::Error::new(
                    name.span(),
                    "key duplicada en el componente",
                ));
            }
        } else {
            let value = if input.peek(syn::token::Brace) {
                let body;
                braced!(body in input);
                let tokens: TokenStream = body.parse()?;
                syn::parse2::<Expr>(tokens.clone())?;
                Value::Expr(canonical_token_text(tokens))
            } else if input.peek(LitStr) {
                Value::Str(input.parse::<LitStr>()?.value())
            } else if input.peek(LitBool) {
                Value::Bool(input.parse::<LitBool>()?.value)
            } else {
                Value::Num(parse_number(input)?)
            };
            props.push((name.to_string(), value));
            prop_spans.push(ViewSpan(name.span()));
        }
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
    }
    Ok((
        key.ok_or_else(|| syn::Error::new(input.span(), "falta la prop `key` del componente"))?,
        props,
        prop_spans,
    ))
}

fn parse_if(input: ParseStream<'_>, span: proc_macro2::Span) -> Result<IfNode, syn::Error> {
    let mut condition_tokens = TokenStream::new();
    while !input.is_empty() && !input.peek(syn::token::Brace) {
        let token: proc_macro2::TokenTree = input.parse()?;
        condition_tokens.extend(std::iter::once(token));
    }
    if condition_tokens.is_empty() {
        return Err(syn::Error::new(span, "falta la condición del bloque if"));
    }
    syn::parse2::<Expr>(condition_tokens.clone())?;
    let cond = canonical_token_text(condition_tokens);
    let then_node = parse_single_node_block(input, "el bloque if")?;
    let else_node = if input.peek(Token![else]) {
        input.parse::<Token![else]>()?;
        Some(Box::new(parse_single_node_block(input, "el bloque else")?))
    } else {
        None
    };
    if then_node.kind.accepts_children() && then_node.key.is_empty() {
        return Err(syn::Error::new(span, "bloque if inválido"));
    }
    Ok(IfNode {
        cond,
        then_node: Box::new(then_node),
        else_node,
    })
}

fn parse_for(input: ParseStream<'_>, _span: proc_macro2::Span) -> Result<ForNode, syn::Error> {
    let item: Ident = input.parse()?;
    input.parse::<Token![in]>()?;
    let each = parse_path_prefix(input)?;
    input.parse::<Token![,]>()?;
    let key_ident: Ident = input.parse()?;
    if key_ident != "key" {
        return Err(syn::Error::new(
            key_ident.span(),
            "se requiere `key = <expr>`",
        ));
    }
    input.parse::<Token![=]>()?;
    let mut key_tokens = TokenStream::new();
    while !input.is_empty() && !input.peek(syn::token::Brace) {
        let token: proc_macro2::TokenTree = input.parse()?;
        key_tokens.extend(std::iter::once(token));
    }
    if key_tokens.is_empty() {
        return Err(syn::Error::new(
            input.span(),
            "se esperaba la expresión de key",
        ));
    }
    syn::parse2::<Expr>(key_tokens.clone())?;
    let body = parse_single_node_block(input, "el cuerpo for")?;
    Ok(ForNode {
        item: item.to_string(),
        each,
        key_expr: canonical_token_text(key_tokens),
        body: Box::new(body),
    })
}

fn canonical_token_text(tokens: TokenStream) -> String {
    fn append(tokens: TokenStream, out: &mut String) {
        let mut needs_separator = false;
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Ident(ident) => {
                    if needs_separator {
                        out.push(' ');
                    }
                    out.push_str(&ident.to_string());
                    needs_separator = true;
                }
                proc_macro2::TokenTree::Literal(literal) => {
                    if needs_separator {
                        out.push(' ');
                    }
                    out.push_str(&literal.to_string());
                    needs_separator = true;
                }
                proc_macro2::TokenTree::Punct(punct) => {
                    out.push(punct.as_char());
                    needs_separator = false;
                }
                proc_macro2::TokenTree::Group(group) => {
                    let (open, close) = match group.delimiter() {
                        proc_macro2::Delimiter::Parenthesis => ('(', ')'),
                        proc_macro2::Delimiter::Brace => ('{', '}'),
                        proc_macro2::Delimiter::Bracket => ('[', ']'),
                        proc_macro2::Delimiter::None => ('\0', '\0'),
                    };
                    if open != '\0' {
                        out.push(open);
                    }
                    append(group.stream(), out);
                    if close != '\0' {
                        out.push(close);
                    }
                    needs_separator = true;
                }
            }
        }
    }
    let mut result = String::new();
    append(tokens, &mut result);
    result
}

fn parse_path_prefix(input: ParseStream<'_>) -> Result<String, syn::Error> {
    let mut segments = Vec::new();
    loop {
        let ident: Ident = input.parse().map_err(|error: syn::Error| {
            syn::Error::new(error.span(), "se esperaba una ruta de campo (a.b.c)")
        })?;
        segments.push(ident.to_string());
        if input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
        } else {
            break;
        }
    }
    Ok(segments.join("."))
}

fn parse_single_node_block(
    input: ParseStream<'_>,
    description: &str,
) -> Result<ViewNode, syn::Error> {
    let body;
    braced!(body in input);
    let lookahead = body.fork();
    let root_name: Ident = lookahead.parse()?;
    if Kind::parse(&root_name.to_string()).is_none() {
        let root_name: Ident = body.parse()?;
        let component_body;
        braced!(component_body in body);
        let (key, props, prop_spans) = parse_component_props(&component_body)?;
        if !body.is_empty() {
            return Err(syn::Error::new(
                body.span(),
                format!("{description} debe contener exactamente un nodo raíz"),
            ));
        }
        // Flow IR still has a ViewNode root. This reserved, non-visual
        // wrapper preserves the component as a first-class child; the macro
        // flattens it for compiled mounts and the hot interpreter dispatches
        // directly to the compiled component resolver.
        return Ok(ViewNode {
            kind: Kind::Column,
            key: format!("__ui_flow_component_root_{key}"),
            props: Vec::new(),
            children: vec![ViewChild::Component {
                name: root_name.to_string(),
                key,
                props,
                span: ViewSpan(root_name.span()),
                prop_spans,
            }],
        });
    }
    let node = parse_node(&body, &mut HashSet::new())?;
    if !body.is_empty() {
        return Err(syn::Error::new(
            body.span(),
            format!("{description} debe contener exactamente un nodo raíz"),
        ));
    }
    Ok(node)
}

fn parse_value(kind: Kind, prop: PropName, input: ParseStream<'_>) -> Result<Value, syn::Error> {
    if input.peek(Ident) && input.fork().parse::<Ident>()? == "token" {
        return parse_theme_token(kind, prop, input);
    }
    if input.peek(syn::token::Brace)
        && !matches!(
            prop,
            PropName::Secure
                | PropName::Sensitive
                | PropName::Restore
                | PropName::RestoreFocus
                | PropName::OnClick
                | PropName::OnBack
                | PropName::OnSubmit
                | PropName::OnEnter
                | PropName::OnBackspaceAtStart
                | PropName::OnChange
                | PropName::EditorRef
        )
    {
        if prop == PropName::Value || kind == Kind::Switch && prop == PropName::Checked {
            return Err(syn::Error::new(
                input.span(),
                "la propiedad debe usar bind(<ruta>)",
            ));
        }
        let body;
        braced!(body in input);
        let tokens: TokenStream = body.parse()?;
        syn::parse2::<Expr>(tokens.clone())?;
        return Ok(Value::Expr(canonical_token_text(tokens)));
    }
    match prop {
        PropName::Padding
        | PropName::Margin
        | PropName::Gap
        | PropName::Radius
        | PropName::FontSize
        | PropName::LineHeight
        | PropName::MaxLines
        | PropName::Border
        | PropName::Opacity => Ok(Value::Num(parse_number(input)?)),
        PropName::Grow | PropName::Shrink | PropName::Min | PropName::Max | PropName::Step => {
            Ok(Value::Num(parse_number(input)?))
        }
        PropName::Width
        | PropName::Height
        | PropName::MinWidth
        | PropName::MaxWidth
        | PropName::MinHeight
        | PropName::MaxHeight => {
            if input.peek(LitStr) {
                let literal: LitStr = input.parse()?;
                match literal.value().as_str() {
                    "auto" => Ok(Value::Str("auto".into())),
                    "100%" => Ok(Value::Str("100%".into())),
                    _ => Err(syn::Error::new(
                        literal.span(),
                        "se esperaba un número, \"100%\" o \"auto\"",
                    )),
                }
            } else {
                Ok(Value::Num(parse_number(input)?))
            }
        }
        PropName::Background
        | PropName::Color
        | PropName::BorderColor
        | PropName::PlaceholderColor
        | PropName::CaretColor
        | PropName::FocusBorderColor
        | PropName::CheckColor => parse_color(input),
        PropName::Placeholder if kind == Kind::Image => parse_color(input),
        PropName::OnClick
        | PropName::OnBack
        | PropName::OnSubmit
        | PropName::OnEnter
        | PropName::OnBackspaceAtStart
        | PropName::OnChange => parse_action(input),
        PropName::EditorRef => parse_editor_ref(input),
        PropName::Secure | PropName::Sensitive | PropName::Restore | PropName::RestoreFocus => {
            input
                .parse::<LitBool>()
                .map(|literal| Value::Bool(literal.value))
                .map_err(|error| syn::Error::new(error.span(), "se esperaba `true` o `false`"))
        }
        PropName::Src => {
            if kind != Kind::Image {
                unreachable!("IR validation rejects src outside Image");
            }
            let literal: LitStr = input.parse()?;
            Ok(Value::Str(literal.value()))
        }
        PropName::Text | PropName::Checked | PropName::Value => {
            parse_bind_or_string(kind, prop, input)
        }
        PropName::Placeholder
        | PropName::Label
        | PropName::A11yLabel
        | PropName::Alt
        | PropName::Align
        | PropName::Justify
        | PropName::Weight
        | PropName::TextAlign
        | PropName::ImeAction
        | PropName::AlignSelf
        | PropName::Wrap
        | PropName::Direction
        | PropName::Fit => {
            let value: LitStr = input.parse().map_err(|error: syn::Error| {
                syn::Error::new(error.span(), "se esperaba un string")
            })?;
            let span = value.span();
            let value = value.value();
            if prop == PropName::ImeAction && !matches!(value.as_str(), "enter" | "done" | "next") {
                return Err(syn::Error::new(
                    span,
                    "ime_action debe ser \"enter\", \"done\" o \"next\"",
                ));
            }
            Ok(Value::Str(value))
        }
    }
}

fn parse_theme_token(
    kind: Kind,
    prop: PropName,
    input: ParseStream<'_>,
) -> Result<Value, syn::Error> {
    let token_ident: Ident = input.parse()?;
    let inner;
    parenthesized!(inner in input);
    let name: Ident = inner.parse().map_err(|error: syn::Error| {
        syn::Error::new(error.span(), "se esperaba un nombre en `token(nombre)`")
    })?;
    if !inner.is_empty() {
        return Err(syn::Error::new(
            inner.span(),
            "`token(...)` admite exactamente un nombre de token",
        ));
    }
    let name_text = name.to_string();
    let actual = token_type(&name_text).ok_or_else(|| {
        syn::Error::new(
            name.span(),
            format!(
                "token de tema desconocido `{name_text}`; consultá la lista documentada de tokens"
            ),
        )
    })?;
    let expected = token_type_for_prop(kind, prop).ok_or_else(|| {
        syn::Error::new(
            token_ident.span(),
            format!(
                "`token(...)` no está permitido para la prop `{}`",
                prop.as_str()
            ),
        )
    })?;
    if actual != expected {
        return Err(syn::Error::new(
            name.span(),
            format!(
                "el token `{name_text}` es de tipo {}, pero `{}` requiere un token de tipo {}",
                actual.as_str(),
                prop.as_str(),
                expected.as_str()
            ),
        ));
    }
    Ok(Value::Token(name_text))
}

fn parse_number(input: ParseStream<'_>) -> Result<f64, syn::Error> {
    let negative = input.peek(Token![-]);
    if negative {
        input.parse::<Token![-]>()?;
    }
    let literal: Lit = input.parse()?;
    let span = literal.span();
    let value = match literal {
        Lit::Int(value) => value
            .base10_parse::<f64>()
            .map_err(|error| syn::Error::new(error.span(), "se esperaba un número"))?,
        Lit::Float(value) => value
            .base10_parse::<f64>()
            .map_err(|error| syn::Error::new(error.span(), "se esperaba un número"))?,
        other => {
            return Err(syn::Error::new(other.span(), "se esperaba un número"));
        }
    };
    if !value.is_finite() {
        return Err(syn::Error::new(span, "se esperaba un número finito"));
    }
    Ok(if negative { -value } else { value })
}

fn parse_color(input: ParseStream<'_>) -> Result<Value, syn::Error> {
    let literal: LitStr = input.parse().map_err(|error: syn::Error| {
        syn::Error::new(
            error.span(),
            "se esperaba un color \"#RRGGBB\" o \"#RRGGBBAA\"",
        )
    })?;
    color_from_hex(&literal.value()).ok_or_else(|| {
        syn::Error::new(
            literal.span(),
            "se esperaba un color \"#RRGGBB\" o \"#RRGGBBAA\"",
        )
    })
}

fn color_from_hex(raw: &str) -> Option<Value> {
    let hex = raw.strip_prefix('#')?;
    match hex.len() {
        6 => {
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            Some(Value::Color(rgb, 1.0))
        }
        8 => {
            let rgb = u32::from_str_radix(&hex[..6], 16).ok()?;
            let alpha = u32::from_str_radix(&hex[6..], 16).ok()?;
            Some(Value::Color(rgb, alpha as f32 / 255.0))
        }
        _ => None,
    }
}

fn parse_bind_or_string(
    kind: Kind,
    prop: PropName,
    input: ParseStream<'_>,
) -> Result<Value, syn::Error> {
    if input.peek(Ident) {
        let peeked: Ident = input.fork().parse()?;
        match peeked.to_string().as_str() {
            "bind" => {
                if !(kind == Kind::Text && prop == PropName::Text
                    || matches!(kind, Kind::TextField | Kind::TextArea) && prop == PropName::Text
                    || matches!(kind, Kind::Checkbox | Kind::Switch) && prop == PropName::Checked
                    || kind == Kind::Slider && prop == PropName::Value)
                {
                    return Err(syn::Error::new(
                        peeked.span(),
                        "bind(...) no está permitido para esta prop",
                    ));
                }
                let _: Ident = input.parse()?;
                let inner;
                parenthesized!(inner in input);
                Ok(Value::Bind(parse_path(&inner)?))
            }
            "action" => Err(syn::Error::new(
                peeked.span(),
                "action(...) no está permitido en esta prop de texto",
            )),
            _ if prop == PropName::Value => Err(syn::Error::new(
                peeked.span(),
                "Slider `value` debe usar bind(<ruta>)",
            )),
            _ => Err(syn::Error::new(
                peeked.span(),
                "se esperaba un string o bind(...)",
            )),
        }
    } else {
        if prop == PropName::Value {
            return Err(syn::Error::new(
                input.span(),
                "Slider `value` debe usar bind(<ruta>)",
            ));
        }
        let literal: LitStr = input.parse().map_err(|error: syn::Error| {
            syn::Error::new(error.span(), "se esperaba un string o bind(...)")
        })?;
        Ok(Value::Str(literal.value()))
    }
}

fn parse_action(input: ParseStream<'_>) -> Result<Value, syn::Error> {
    let ident: Ident = input
        .parse()
        .map_err(|error: syn::Error| syn::Error::new(error.span(), "se esperaba action(<ruta>)"))?;
    if ident != "action" {
        return Err(syn::Error::new(
            ident.span(),
            "se esperaba action(<ruta o llamada a método>) en una prop de evento",
        ));
    }
    let inner;
    parenthesized!(inner in input);
    let tokens: TokenStream = inner.parse()?;
    let expression = syn::parse2::<Expr>(tokens.clone())?;
    let valid_receiver = |expression: &Expr| match expression {
        Expr::Path(path) => path.qself.is_none(),
        Expr::Field(field) => valid_action_receiver(&field.base),
        _ => false,
    };
    let valid = match &expression {
        Expr::Path(path) => path.qself.is_none(),
        Expr::Field(field) => {
            valid_receiver(&field.base) && matches!(field.member, syn::Member::Named(_))
        }
        Expr::MethodCall(call) => valid_receiver(&call.receiver),
        Expr::Call(call) => matches!(&*call.func, Expr::Path(path) if path.qself.is_none()),
        _ => false,
    };
    if !valid {
        return Err(syn::Error::new(
            expression.span(),
            "action(...) debe ser una ruta o una llamada a método, por ejemplo action(model.enter(id))",
        ));
    }
    Ok(Value::Action(canonical_token_text(tokens)))
}

fn valid_action_receiver(expression: &Expr) -> bool {
    match expression {
        Expr::Path(path) => path.qself.is_none(),
        Expr::Field(field) => valid_action_receiver(&field.base),
        _ => false,
    }
}

fn parse_editor_ref(input: ParseStream<'_>) -> Result<Value, syn::Error> {
    let _keyword: Token![ref] = input
        .parse()
        .map_err(|error: syn::Error| syn::Error::new(error.span(), "se esperaba ref(<ruta>)"))?;
    let inner;
    parenthesized!(inner in input);
    Ok(Value::EditorRef(parse_path(&inner)?))
}

fn parse_path(input: ParseStream<'_>) -> Result<String, syn::Error> {
    let mut segments = Vec::new();
    loop {
        let ident: Ident = input.parse().map_err(|error: syn::Error| {
            syn::Error::new(error.span(), "se esperaba una ruta de campo (a.b.c)")
        })?;
        segments.push(ident.to_string());
        if input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
        } else {
            break;
        }
    }
    if !input.is_empty() {
        return Err(syn::Error::new(
            input.span(),
            "se esperaba una ruta de campo (a.b.c)",
        ));
    }
    Ok(segments.join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> ViewNode {
        let tokens: TokenStream = source.parse().expect("tokens");
        parse_view(tokens).expect("vista válida")
    }

    fn parse_error(source: &str) -> syn::Error {
        let tokens: TokenStream = source.parse().expect("tokens");
        parse_view(tokens).expect_err("vista inválida")
    }

    #[test]
    fn parses_the_reference_view() {
        let node = parse(
            r##"
            Column {
                key: "tarjeta",
                padding: 20,
                gap: 8,
                background: "#1E2638",
                radius: 16,
                Text {
                    key: "saludo",
                    text: bind(modelo.mensaje),
                    font_size: 16,
                    color: "#E8E8F0",
                }
                Button {
                    key: "saludar",
                    text: "Saludar",
                    on_click: action(modelo.saludar),
                }
            }
            "##,
        );

        assert_eq!(node.kind, Kind::Column);
        assert_eq!(node.key, "tarjeta");
        assert_eq!(node.children.len(), 2);
        let ViewChild::Node(first) = &node.children[0] else {
            panic!("primer hijo debe ser nodo");
        };
        assert_eq!(first.kind, Kind::Text);
        assert_eq!(
            first.props[0],
            (PropName::Text, Value::Bind("modelo.mensaje".to_string()))
        );
        let ViewChild::Node(second) = &node.children[1] else {
            panic!("segundo hijo debe ser nodo");
        };
        assert_eq!(second.kind, Kind::Button);
        assert_eq!(
            second.props[1],
            (
                PropName::OnClick,
                Value::Action("modelo.saludar".to_string())
            )
        );
    }

    #[test]
    fn editor_typography_and_block_actions_accept_aliases() {
        let node = parse(
            r##"TextArea {
                key: "nota",
                text: "",
                font_weight: "bold",
                line_height: 1.6,
                text_align: "center",
                placeholder_color: "#AABBCC",
                background: "#00000000",
                border: 0,
                padding: 0,
                on_enter: action(model.enter),
                on_backspace_at_start: action(model.join_previous)
            }"##,
        );
        assert!(
            node.props
                .iter()
                .any(|(prop, value)| *prop == PropName::Weight
                    && value == &Value::Str("bold".to_string()))
        );
        assert!(
            node.props
                .iter()
                .any(|(prop, value)| *prop == PropName::OnEnter
                    && value == &Value::Action("model.enter".to_string()))
        );
        assert!(
            node.props
                .iter()
                .any(|(prop, value)| *prop == PropName::OnBackspaceAtStart
                    && value == &Value::Action("model.join_previous".to_string()))
        );
        assert_eq!(PropName::parse("weight"), Some(PropName::Weight));
        assert_eq!(PropName::parse("font_weight"), Some(PropName::Weight));
    }

    #[test]
    fn block_editor_payload_actions_change_and_ref_round_trip() {
        let node = parse(
            r#"TextArea {
                key: "parrafo",
                text: bind(bloque.texto),
                on_enter: action(modelo.separar(bloque.id)),
                on_backspace_at_start: action(modelo.unir(bloque.id)),
                on_change: action(modelo.texto_cambio),
                editor_ref: ref(bloque.editor)
            }"#,
        );
        assert!(node.props.iter().any(|(prop, value)| {
            *prop == PropName::OnEnter
                && value == &Value::Action("modelo.separar(bloque.id)".into())
        }));
        assert!(node.props.iter().any(|(prop, value)| {
            *prop == PropName::OnBackspaceAtStart
                && value == &Value::Action("modelo.unir(bloque.id)".into())
        }));
        assert!(node.props.iter().any(|(prop, value)| {
            *prop == PropName::OnChange && value == &Value::Action("modelo.texto_cambio".into())
        }));
        assert!(node.props.iter().any(|(prop, value)| {
            *prop == PropName::EditorRef && value == &Value::EditorRef("bloque.editor".into())
        }));

        let encoded = crate::ir::encode(&node);
        assert_eq!(crate::ir::decode(&encoded).unwrap(), node);
    }

    #[test]
    fn optional_trailing_comma_and_no_comma_between_children() {
        let node = parse(
            r#"Row { key: "fila", padding: 4, Text { key: "a", text: "A" } Text { key: "b", text: "B" }, }"#,
        );
        assert_eq!(node.children.len(), 2);
        assert_eq!(node.kind, Kind::Row);
    }

    #[test]
    fn reactive_blocks_parse_and_round_trip_through_the_ir() {
        let node = parse(
            r#"
            Column { key: "root",
                if model.visible { Text { key: "on", text: "Sí" } }
                else { Text { key: "off", text: "No" } }
                for it in model.items, key = it.id {
                    Row { key: "row", Text { key: "name", text: bind(it.nombre) } }
                }
            }
            "#,
        );
        assert!(matches!(node.children[0], ViewChild::If(_)));
        assert!(matches!(node.children[1], ViewChild::For(_)));
        let encoded = crate::encode(&node);
        assert_eq!(crate::decode(&encoded).unwrap(), node);
    }

    #[test]
    fn normalizes_path_spaces() {
        let node = parse(r#"Text { key: "a", text: bind( modelo . mensaje ) }"#);
        assert_eq!(node.props[0].1, Value::Bind("modelo.mensaje".to_string()));
    }

    #[test]
    fn accepts_color_with_alpha() {
        let node = parse(r##"Column { key: "a", background: "#11223380" }"##);
        match &node.props[0].1 {
            Value::Color(rgb, alpha) => {
                assert_eq!(*rgb, 0x11_22_33);
                assert!((*alpha - 128.0 / 255.0).abs() < f32::EPSILON);
            }
            other => panic!("se esperaba color: {other:?}"),
        }
    }

    #[test]
    fn parses_typed_theme_tokens_for_color_spacing_radius_and_typography() {
        let node = parse(
            r##"Column { key: "root", background: token(surface), padding: token(space_lg), radius: token(radius_md),
                Text { key: "label", text: "Hola", font_size: token(font_size), color: token(on_surface) }
            }"##,
        );
        assert_eq!(
            node.props,
            vec![
                (PropName::Background, Value::Token("surface".into())),
                (PropName::Padding, Value::Token("space_lg".into())),
                (PropName::Radius, Value::Token("radius_md".into())),
            ]
        );
        let ViewChild::Node(label) = &node.children[0] else {
            panic!("se esperaba Text");
        };
        assert_eq!(
            label.props,
            vec![
                (PropName::Text, Value::Str("Hola".into())),
                (PropName::FontSize, Value::Token("font_size".into())),
                (PropName::Color, Value::Token("on_surface".into())),
            ]
        );
        assert_eq!(crate::decode(&crate::encode(&node)).unwrap(), node);
    }

    #[test]
    fn rejects_missing_or_wrong_type_theme_tokens_with_clear_diagnostics() {
        let unknown = parse_error(r#"Text { key: "t", text: "x", color: token(missing) }"#);
        assert!(
            unknown
                .to_string()
                .contains("token de tema desconocido `missing`")
        );

        let wrong_type = parse_error(r#"Column { key: "root", padding: token(primary) }"#);
        assert!(
            wrong_type
                .to_string()
                .contains("`padding` requiere un token de tipo espaciado"),
            "{wrong_type}"
        );

        let unsupported =
            parse_error(r#"Text { key: "t", text: "x", a11y_label: token(primary) }"#);
        assert!(
            unsupported
                .to_string()
                .contains("`token(...)` no está permitido para la prop `a11y_label`"),
            "{unsupported}"
        );
    }

    #[test]
    fn parses_rust_expressions_as_ir_values() {
        let node = parse(
            r##"Column { key: "root", padding: {12.0}, background: {color()}, Text {
                key: "text", text: {format!("item {}", index)}, color: {"#AABBCC"}
            } }"##,
        );
        assert_eq!(node.props[0].1, Value::Expr("12.0".into()));
        assert_eq!(node.props[1].1, Value::Expr("color()".into()));
        let ViewChild::Node(text) = &node.children[0] else {
            panic!("se esperaba Text");
        };
        assert_eq!(
            text.props[0].1,
            Value::Expr("format!(\"item {}\",index)".into())
        );
        assert_eq!(text.props[1].1, Value::Expr("\"#AABBCC\"".into()));
        assert_eq!(crate::decode(&crate::encode(&node)).unwrap(), node);
    }

    #[test]
    fn image_sources_fit_and_placeholder_round_trip_and_diff() {
        let before = parse(
            "Image { key: \"hero\", src: \"assets/a.png\", width: 80, height: 40, fit: \"contain\", placeholder: \"#112233\" }",
        );
        let encoded = crate::encode(&before);
        assert_eq!(crate::decode(&encoded).unwrap(), before);

        let after = parse(
            "Image { key: \"hero\", src: { next_image.as_str() }, width: 96, height: 40, fit: \"cover\", placeholder: \"#112233\" }",
        );
        assert!(matches!(
            after.props.iter().find(|(prop, _)| *prop == PropName::Src),
            Some((_, Value::Expr(_)))
        ));
        let diff = crate::diff(&before, &after);
        assert_eq!(diff.changed_props.len(), 1);
        assert_eq!(
            diff.changed_props[0].props,
            vec![
                (PropName::Width, Some(Value::Num(96.))),
                (
                    PropName::Src,
                    Some(Value::Expr("next_image.as_str()".into()))
                ),
                (PropName::Fit, Some(Value::Str("cover".into()))),
            ]
        );
    }

    #[test]
    fn rejects_unknown_kind() {
        let error = parse_error(r#"Div { key: "a" }"#);
        assert!(error.to_string().contains("kind desconocido `Div`"));
    }

    #[test]
    fn parses_component_children_and_round_trips_literals() {
        let tokens = "Column { key: \"root\", Tarjeta { key: \"card\", titulo: \"Café\", activo: true, count: 3 } }"
            .parse().unwrap();
        let node = parse_view(tokens).unwrap();
        assert!(
            matches!(&node.children[0], ViewChild::Component { name, props, .. }
            if name == "Tarjeta" && props.len() == 3)
        );
        assert_eq!(crate::decode(&crate::encode(&node)).unwrap(), node);
    }

    #[test]
    fn rejects_unknown_prop() {
        let error = parse_error(r#"Column { key: "a", foo: 1 }"#);
        assert!(error.to_string().contains("prop desconocida `foo`"));
    }

    #[test]
    fn rejects_prop_not_allowed_for_kind() {
        let error = parse_error(r#"Text { key: "a", text: "x", gap: 4 }"#);
        assert!(
            error
                .to_string()
                .contains("prop `gap` no permitida en Text")
        );
    }

    #[test]
    fn rejects_missing_key() {
        let error = parse_error(r#"Text { text: "x" }"#);
        assert!(error.to_string().contains("falta la prop `key`"));
    }

    #[test]
    fn rejects_duplicate_key_in_view() {
        let error = parse_error(r#"Column { key: "a", Text { key: "a", text: "x" } }"#);
        assert!(error.to_string().contains("key duplicada en la vista"));
    }

    #[test]
    fn rejects_invalid_number() {
        let error = parse_error(r#"Column { key: "a", padding: "4" }"#);
        assert!(error.to_string().contains("se esperaba un número"));
    }

    #[test]
    fn rejects_invalid_color() {
        let error = parse_error(r##"Column { key: "a", background: "#12" }"##);
        assert!(error.to_string().contains("se esperaba un color"));
    }

    #[test]
    fn rejects_children_on_text() {
        let error = parse_error(r#"Text { key: "a", text: "x", Text { key: "b", text: "y" } }"#);
        assert!(error.to_string().contains("Text no admite hijos"));
    }

    #[test]
    fn rejects_bind_outside_text_of_text() {
        let error = parse_error(r#"Button { key: "a", text: bind(modelo.x) }"#);
        assert!(
            error
                .to_string()
                .contains("bind(...) no está permitido para esta prop")
        );
    }

    #[test]
    fn rejects_action_in_text_prop() {
        let error = parse_error(r#"Text { key: "a", text: action(modelo.x) }"#);
        assert!(
            error
                .to_string()
                .contains("action(...) no está permitido en esta prop de texto")
        );
    }

    #[test]
    fn rejects_bind_in_on_click() {
        let error = parse_error(r#"Button { key: "a", text: "x", on_click: bind(modelo.x) }"#);
        assert!(
            error
                .to_string()
                .contains("se esperaba action(<ruta o llamada a método>)")
        );
    }

    #[test]
    fn rejects_missing_text() {
        let error = parse_error(r#"Button { key: "a" }"#);
        assert!(error.to_string().contains("falta la prop `text`"));
    }

    #[test]
    fn editor_text_is_optional() {
        let tokens =
            syn::parse_str(r#"Column { key: "root", TextField { key: "field" } }"#).unwrap();
        assert!(parse_view(tokens).is_ok());
    }

    #[test]
    fn rejects_two_roots() {
        let error = parse_error(r#"Text { key: "a", text: "x" } Text { key: "b", text: "y" }"#);
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn parses_switch_and_slider_controlled_props() {
        let node = parse(
            r#"
            Column { key: "controls",
                Switch {
                    key: "switch",
                    label: "Wi-Fi",
                    checked: bind(model.enabled),
                    on_change: action(model.changed)
                }
                Slider {
                    key: "slider",
                    label: "Level",
                    value: bind(model.level),
                    min: -1,
                    max: 10,
                    step: 0.5,
                    width: 220,
                    on_change: action(model.changed)
                }
            }
            "#,
        );
        let ViewChild::Node(switch) = &node.children[0] else {
            panic!("se esperaba Switch");
        };
        assert_eq!(switch.kind, Kind::Switch);
        let checked = switch
            .props
            .iter()
            .find(|(prop, _)| *prop == PropName::Checked)
            .unwrap();
        assert_eq!(checked.1, Value::Bind("model.enabled".into()));

        let ViewChild::Node(slider) = &node.children[1] else {
            panic!("se esperaba Slider");
        };
        assert_eq!(slider.kind, Kind::Slider);
        let value = slider
            .props
            .iter()
            .find(|(prop, _)| *prop == PropName::Value)
            .unwrap();
        assert_eq!(value.1, Value::Bind("model.level".into()));
        let step = slider
            .props
            .iter()
            .find(|(prop, _)| *prop == PropName::Step)
            .unwrap();
        assert_eq!(step.1, Value::Num(0.5));
    }

    #[test]
    fn secure_y_sensitive_son_literales_y_solo_de_editores() {
        let tokens = |source: &str| source.parse::<TokenStream>().unwrap();
        let node = parse_view(tokens(
            r#"Column {
            key: "raiz",
            TextField { key: "a", text: bind(m.a), secure: true }
            TextArea { key: "b", text: bind(m.b), sensitive: true }
            TextField { key: "c", text: bind(m.c), secure: false, sensitive: false }
            TextField { key: "d", text: bind(m.a) }
            for fila in m.filas, key = fila.id {
                TextField { key: "e", text: bind(fila.e), sensitive: true }
            }
        }"#,
        ))
        .unwrap();
        assert_eq!(node.sensitive_binds(), ["m.a", "m.b", "fila.e"]);
        assert_eq!(crate::decode(&crate::encode(&node)).unwrap(), node);

        for invalid in [
            r#"TextField { key: "a", secure: { dinamico } }"#,
            r#"TextField { key: "a", sensitive: bind(m.a) }"#,
            r#"TextField { key: "a", sensitive: "true" }"#,
            r#"Text { key: "a", text: "x", sensitive: true }"#,
        ] {
            assert!(parse_view(tokens(invalid)).is_err());
        }
    }
}
