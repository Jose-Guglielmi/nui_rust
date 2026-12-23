//! Intérprete deliberadamente acotado para expresiones `view!` en hot reload.
//!
//! Solo resuelve paths ya enlazados y construcciones declarativas sin efectos.
//! No ejecuta Rust ni compila código recibido por la IR. Las operaciones que
//! necesitan un valor no disponible se rechazan para que el llamador pida un
//! rebuild antes de mutar el árbol.

use std::collections::HashMap;

/// Valor escalar que puede viajar por la IR del hot reload.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Número evaluado como `f64`.
    Num(f64),
    /// Booleano.
    Bool(bool),
    /// Texto propio.
    Str(String),
}

const INTERNAL_PREFIX: &str = "\0NUI-HOT-V1:";

/// Construye un valor de secuencia para las lecturas type-erased de `Vec`.
///
/// La IR pública sigue siendo escalar. Este contenedor interno permite evaluar
/// métodos de lectura como `len`, `contains` e indexación sin exponer tipos
/// arbitrarios al protocolo.
pub(crate) fn sequence(values: impl IntoIterator<Item = Value>) -> Value {
    internal_container("vec", values)
}

/// Construye un valor opcional para las lecturas type-erased de `Option`.
pub(crate) fn option(value: Option<Value>) -> Value {
    let values = value.into_iter();
    internal_container("option", values)
}

fn internal_container(kind: &str, values: impl IntoIterator<Item = Value>) -> Value {
    let mut encoded = format!("{INTERNAL_PREFIX}{kind}:");
    for value in values {
        let (tag, text) = match value {
            Value::Num(value) => ('n', value.to_string()),
            Value::Bool(value) => ('b', value.to_string()),
            Value::Str(value) => ('s', value),
        };
        use std::fmt::Write as _;
        let _ = write!(encoded, "{tag}{}:", text.len());
        encoded.push_str(&text);
    }
    Value::Str(encoded)
}

fn decode_internal(value: &Value) -> Option<(&str, Vec<Value>)> {
    let Value::Str(encoded) = value else {
        return None;
    };
    decode_internal_string(encoded)
}

fn decode_internal_string(encoded: &str) -> Option<(&str, Vec<Value>)> {
    let rest = encoded.strip_prefix(INTERNAL_PREFIX)?;
    let (kind, payload) = rest.split_once(':')?;
    let mut values = Vec::new();
    let mut offset = 0;
    while offset < payload.len() {
        let bytes = payload.as_bytes();
        let tag = *bytes.get(offset)?;
        offset += 1;
        let colon = payload[offset..].find(':')? + offset;
        let len = payload[offset..colon].parse::<usize>().ok()?;
        offset = colon + 1;
        let end = offset.checked_add(len)?;
        let text = payload.get(offset..end)?;
        let decoded = match tag {
            b'n' => Value::Num(text.parse().ok()?),
            b'b' => Value::Bool(text.parse().ok()?),
            b's' => Value::Str(text.to_owned()),
            _ => return None,
        };
        values.push(decoded);
        offset = end;
    }
    Some((kind, values))
}

/// Evalúa una expresión del subconjunto usando los valores enlazados.
pub fn evaluate(source: &str, values: &HashMap<String, Value>) -> Result<Value, String> {
    let mut parser = Parser::new(source)?;
    let value = parser.expression(0, values)?;
    if parser.peek().is_some() {
        return Err(parser.unsupported("tokens finales no consumidos"));
    }
    Ok(value)
}

/// Devuelve las rutas enlazadas que aparecen en la expresión, en orden de
/// primera aparición y sin duplicados. Los nombres de método, tipos de cast y
/// argumentos nombrados explícitos no se reportan como rutas.
#[cfg(debug_assertions)]
pub fn referenced_paths(source: &str) -> Result<Vec<String>, String> {
    let tokens = tokenize(source)?;
    let mut paths = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let Token::Ident(name) = &tokens[index] else {
            index += 1;
            continue;
        };
        if name == "format" {
            for capture in format_macro_captures(&tokens, index) {
                if !paths.contains(&capture) {
                    paths.push(capture);
                }
            }
            index += 1;
            continue;
        }
        if name == "as" {
            index += 1;
            if matches!(tokens.get(index), Some(Token::Ident(_))) {
                index += 1;
                while tokens.get(index) == Some(&Token::ColonColon)
                    && matches!(tokens.get(index + 1), Some(Token::Ident(_)))
                {
                    index += 2;
                }
            }
            continue;
        }
        if matches!(name.as_str(), "if" | "else" | "match" | "true" | "false")
            || matches!(
                tokens.get(index.wrapping_sub(1)),
                Some(Token::Dot | Token::ColonColon)
            )
            || tokens.get(index + 1) == Some(&Token::Eq)
            || is_match_pattern(&tokens, index)
        {
            index += 1;
            continue;
        }

        let mut path = name.clone();
        let mut cursor = index + 1;
        loop {
            match (tokens.get(cursor), tokens.get(cursor + 1)) {
                (Some(Token::ColonColon), Some(Token::Ident(segment))) => {
                    path.push_str("::");
                    path.push_str(segment);
                    cursor += 2;
                }
                (Some(Token::Dot), Some(Token::Ident(segment)))
                    if tokens.get(cursor + 2) != Some(&Token::LParen) =>
                {
                    path.push('.');
                    path.push_str(segment);
                    cursor += 2;
                }
                _ => break,
            }
        }
        let is_call = tokens.get(cursor) == Some(&Token::LParen);
        if !is_call
            && !matches!(path.as_str(), "None" | "Some" | "true" | "false")
            && !paths.contains(&path)
        {
            paths.push(path);
        }
        index = cursor.max(index + 1);
    }
    Ok(paths)
}

#[cfg(debug_assertions)]
fn format_macro_captures(tokens: &[Token], index: usize) -> Vec<String> {
    if tokens.get(index + 1) != Some(&Token::Bang) || tokens.get(index + 2) != Some(&Token::LParen)
    {
        return Vec::new();
    }
    let Some(Token::String(format)) = tokens.get(index + 3) else {
        return Vec::new();
    };

    let explicit_names = tokens[index + 4..]
        .windows(2)
        .filter_map(|pair| match pair {
            [Token::Ident(name), Token::Eq] => Some(name.as_str()),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    format_capture_names(format)
        .into_iter()
        .filter(|name| !explicit_names.contains(name.as_str()))
        .collect()
}

#[cfg(debug_assertions)]
fn format_capture_names(format: &str) -> Vec<String> {
    let mut captures = Vec::new();
    let mut chars = format.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                let mut field = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    field.push(next);
                }
                if !closed {
                    break;
                }
                let key = field.split_once(':').map_or(field.as_str(), |(key, _)| key);
                let mut characters = key.chars();
                if characters
                    .next()
                    .is_some_and(|first| first == '_' || first.is_alphabetic())
                    && characters.all(|character| character == '_' || character.is_alphanumeric())
                    && !captures.iter().any(|capture| capture == key)
                {
                    captures.push(key.to_owned());
                }
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            _ => {}
        }
    }
    captures
}

#[cfg(debug_assertions)]
fn is_match_pattern(tokens: &[Token], index: usize) -> bool {
    if !matches!(
        tokens.get(index.wrapping_sub(1)),
        Some(Token::LBrace | Token::Comma)
    ) {
        return false;
    }
    let mut cursor = index + 1;
    while tokens.get(cursor) == Some(&Token::ColonColon)
        && matches!(tokens.get(cursor + 1), Some(Token::Ident(_)))
    {
        cursor += 2;
    }
    tokens.get(cursor) == Some(&Token::FatArrow)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    String(String),
    Ident(String),
    Op(&'static str),
    Bang,
    Dot,
    Amp,
    ColonColon,
    FatArrow,
    Eq,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Eof,
}

struct Parser {
    source: String,
    tokens: Vec<Token>,
    cursor: usize,
}

impl Parser {
    fn new(source: &str) -> Result<Self, String> {
        Ok(Self {
            source: source.to_owned(),
            tokens: tokenize(source)?,
            cursor: 0,
        })
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens
            .get(self.cursor)
            .filter(|token| **token != Token::Eof)
    }

    fn peek_n(&self, offset: usize) -> Option<&Token> {
        self.tokens
            .get(self.cursor + offset)
            .filter(|token| **token != Token::Eof)
    }

    fn take(&mut self) -> Token {
        let token = self.tokens[self.cursor].clone();
        self.cursor += 1;
        token
    }

    fn unsupported(&self, reason: &str) -> String {
        format!(
            "expresión fuera del subconjunto: {reason} ({:?})",
            self.source
        )
    }

    fn expression(
        &mut self,
        min_precedence: u8,
        values: &HashMap<String, Value>,
    ) -> Result<Value, String> {
        let mut left = self.prefix(values)?;
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.take();
                    let member = self.take();
                    match member {
                        Token::Ident(name) if self.peek() == Some(&Token::LParen) => {
                            left = self.method(left, &name, values)?;
                        }
                        Token::Ident(name) => {
                            left = field(left, &name).map_err(|reason| self.unsupported(reason))?;
                        }
                        Token::Number(number)
                            if number.fract() == 0.0
                                && (0.0..=usize::MAX as f64).contains(&number) =>
                        {
                            left = field(left, &(number as usize).to_string())
                                .map_err(|reason| self.unsupported(reason))?;
                        }
                        _ => return Err(self.unsupported("campo o método inválido después de `.`")),
                    }
                }
                Some(Token::LBracket) => {
                    self.take();
                    let index = self.expression(0, values)?;
                    if self.take() != Token::RBracket {
                        return Err(self.unsupported("índice sin `]`"));
                    }
                    left = index_value(left, index).map_err(|reason| self.unsupported(reason))?;
                }
                Some(Token::Ident(name)) if name == "as" => {
                    self.take();
                    let target = match self.take() {
                        Token::Ident(target) => target,
                        _ => {
                            return Err(
                                self.unsupported("se esperaba un tipo numérico después de `as`")
                            );
                        }
                    };
                    left = cast(left, &target).map_err(|reason| self.unsupported(reason))?;
                }
                Some(Token::Op(operator)) => {
                    let Some((precedence, right_associative)) = precedence(operator) else {
                        break;
                    };
                    if precedence < min_precedence {
                        break;
                    }
                    let operator = *operator;
                    self.take();
                    let right = self.expression(
                        if right_associative {
                            precedence
                        } else {
                            precedence + 1
                        },
                        values,
                    )?;
                    left = apply_binary(operator, left, right)
                        .map_err(|reason| self.unsupported(reason))?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn prefix(&mut self, values: &HashMap<String, Value>) -> Result<Value, String> {
        let value = match self.take() {
            Token::Number(number) => Value::Num(number),
            Token::String(value) => Value::Str(value),
            Token::Bang => match self.expression(7, values)? {
                Value::Bool(value) => Value::Bool(!value),
                _ => return Err(self.unsupported("`!` requiere un booleano")),
            },
            Token::Amp => self.expression(7, values)?,
            Token::Op("-") => match self.expression(7, values)? {
                Value::Num(value) => Value::Num(-value),
                _ => return Err(self.unsupported("el signo unario requiere un número")),
            },
            Token::LParen => {
                if self.peek() == Some(&Token::RParen) {
                    return Err(self.unsupported("la tupla unitaria `()` no está admitida"));
                }
                let first = self.expression(0, values)?;
                if self.peek() == Some(&Token::Comma) {
                    let mut items = vec![first];
                    while self.peek() == Some(&Token::Comma) {
                        self.take();
                        if self.peek() == Some(&Token::RParen) {
                            break;
                        }
                        items.push(self.expression(0, values)?);
                    }
                    if self.take() != Token::RParen {
                        return Err(self.unsupported("tupla sin cerrar"));
                    }
                    encode_tuple(items)
                } else {
                    if self.take() != Token::RParen {
                        return Err(self.unsupported("paréntesis sin cerrar"));
                    }
                    first
                }
            }
            Token::LBracket => {
                let mut items = Vec::new();
                if self.peek() != Some(&Token::RBracket) {
                    loop {
                        items.push(self.expression(0, values)?);
                        if self.peek() != Some(&Token::Comma) {
                            break;
                        }
                        self.take();
                        if self.peek() == Some(&Token::RBracket) {
                            break;
                        }
                    }
                }
                if self.take() != Token::RBracket {
                    return Err(self.unsupported("secuencia sin cerrar"));
                }
                sequence(items)
            }
            Token::Ident(name) if name == "if" => return self.if_expression(values),
            Token::Ident(name) if name == "match" => return self.match_expression(values),
            Token::Ident(name) if name == "true" => Value::Bool(true),
            Token::Ident(name) if name == "false" => Value::Bool(false),
            Token::Ident(name) if name == "None" => {
                internal_container("option", std::iter::empty())
            }
            Token::Ident(name) if name == "format" && self.peek() == Some(&Token::Bang) => {
                self.take();
                return self.format_macro(values);
            }
            Token::Ident(name) => self.path_value(name, values)?,
            _ => return Err(self.unsupported("token u operador no permitido")),
        };
        Ok(value)
    }

    fn path_value(
        &mut self,
        first: String,
        values: &HashMap<String, Value>,
    ) -> Result<Value, String> {
        let mut segments = vec![first];
        while self.peek() == Some(&Token::ColonColon)
            && matches!(self.peek_n(1), Some(Token::Ident(_)))
        {
            self.take();
            if let Token::Ident(segment) = self.take() {
                segments.push(segment);
            }
        }
        while self.peek() == Some(&Token::Dot) {
            let Some(member) = self.peek_n(1).cloned() else {
                break;
            };
            if matches!(self.peek_n(2), Some(Token::LParen)) {
                break;
            }
            match member {
                Token::Ident(member) => {
                    self.take();
                    self.take();
                    segments.push(member);
                }
                Token::Number(index) if index.fract() == 0.0 => {
                    self.take();
                    self.take();
                    segments.push((index as usize).to_string());
                }
                _ => break,
            }
        }

        let mut consumed = segments.len();
        let mut value = None;
        while consumed > 0 {
            let key = segments[..consumed].join(".");
            if let Some(found) = values.get(&key) {
                value = Some(found.clone());
                break;
            }
            let rust_path = segments[..consumed].join("::");
            if let Some(found) = values.get(&rust_path) {
                value = Some(found.clone());
                break;
            }
            consumed -= 1;
        }
        let Some(mut value) = value else {
            return Err(self.unsupported(&format!("ruta no enlazada: `{}`", segments.join("."))));
        };
        for segment in &segments[consumed..] {
            value = field(value, segment).map_err(|reason| self.unsupported(reason))?;
        }
        Ok(value)
    }

    fn method(
        &mut self,
        receiver: Value,
        name: &str,
        values: &HashMap<String, Value>,
    ) -> Result<Value, String> {
        if self.take() != Token::LParen {
            return Err(self.unsupported("llamada de método mal formada"));
        }
        let mut args = Vec::new();
        while self.peek() != Some(&Token::RParen) {
            if self.peek().is_none() {
                return Err(self.unsupported("llamada de método sin cerrar"));
            }
            args.push(self.expression(0, values)?);
            if self.peek() == Some(&Token::Comma) {
                self.take();
                if self.peek() == Some(&Token::RParen) {
                    break;
                }
            } else {
                break;
            }
        }
        if self.take() != Token::RParen {
            return Err(self.unsupported("llamada de método sin cerrar"));
        }
        apply_method(receiver, name, &args).map_err(|reason| self.unsupported(reason))
    }

    fn if_expression(&mut self, values: &HashMap<String, Value>) -> Result<Value, String> {
        let condition = self.expression(0, values)?;
        if self.take() != Token::LBrace {
            return Err(self.unsupported("se esperaba `{` después de la condición"));
        }
        let then_value = self.expression(0, values)?;
        if self.take() != Token::RBrace || self.take() != Token::Ident("else".into()) {
            return Err(self.unsupported("`if` requiere `else`"));
        }
        if self.take() != Token::LBrace {
            return Err(self.unsupported("se esperaba `{` después de `else`"));
        }
        let else_value = self.expression(0, values)?;
        if self.take() != Token::RBrace {
            return Err(self.unsupported("bloque `else` sin cerrar"));
        }
        if std::mem::discriminant(&then_value) != std::mem::discriminant(&else_value) {
            return Err(self.unsupported("ramas `if` con tipos distintos"));
        }
        match condition {
            Value::Bool(true) => Ok(then_value),
            Value::Bool(false) => Ok(else_value),
            _ => Err(self.unsupported("la condición de `if` no es booleana")),
        }
    }

    fn match_expression(&mut self, values: &HashMap<String, Value>) -> Result<Value, String> {
        let value = self.expression(0, values)?;
        if self.take() != Token::LBrace {
            return Err(self.unsupported("se esperaba `{` después del scrutinee de `match`"));
        }
        let mut fallback = None;
        let mut selected = None;
        while self.peek() != Some(&Token::RBrace) {
            let pattern = match self.take() {
                Token::Ident(name) if name == "_" => None,
                Token::Ident(name) if name == "true" => Some(Value::Bool(true)),
                Token::Ident(name) if name == "false" => Some(Value::Bool(false)),
                Token::Ident(name) if name == "None" => {
                    Some(internal_container("option", std::iter::empty()))
                }
                Token::Ident(first) => {
                    let mut path = first;
                    while self.peek() == Some(&Token::ColonColon) {
                        self.take();
                        match self.take() {
                            Token::Ident(segment) => {
                                path.push_str("::");
                                path.push_str(&segment);
                            }
                            _ => return Err(self.unsupported("patrón de enum complejo")),
                        }
                    }
                    Some(Value::Str(format!("{INTERNAL_PREFIX}enum:{path}")))
                }
                Token::String(text) => Some(Value::Str(text)),
                Token::Number(number) => Some(Value::Num(number)),
                _ => return Err(self.unsupported("match solo admite literales, variantes y `_`")),
            };
            if self.take() != Token::FatArrow {
                return Err(self.unsupported("se esperaba `=>` en el brazo de `match`"));
            }
            let arm = self.expression(0, values)?;
            if pattern.is_none() {
                fallback = Some(arm.clone());
            } else if pattern
                .as_ref()
                .is_some_and(|pattern| pattern_matches(pattern, &value))
            {
                selected = Some(arm);
            }
            if self.peek() == Some(&Token::Comma) {
                self.take();
            } else if self.peek() != Some(&Token::RBrace) {
                return Err(self.unsupported("se esperaba `,` entre brazos de `match`"));
            }
        }
        self.take();
        selected
            .or(fallback)
            .ok_or_else(|| self.unsupported("`match` sin brazo coincidente ni `_`"))
    }

    fn format_macro(&mut self, values: &HashMap<String, Value>) -> Result<Value, String> {
        if self.take() != Token::LParen {
            return Err(self.unsupported("`format!` requiere paréntesis"));
        }
        let Token::String(format) = self.take() else {
            return Err(self.unsupported("`format!` requiere un literal de formato"));
        };
        let mut positional = Vec::new();
        let mut named = HashMap::new();
        while self.peek() == Some(&Token::Comma) {
            self.take();
            if self.peek() == Some(&Token::RParen) {
                break;
            }
            let named_arg = match (self.peek(), self.peek_n(1)) {
                (Some(Token::Ident(name)), Some(Token::Eq)) => Some(name.clone()),
                _ => None,
            };
            if let Some(name) = named_arg {
                self.take();
                self.take();
                let value = self.expression(0, values)?;
                named.insert(name, value);
            } else {
                positional.push(self.expression(0, values)?);
            }
        }
        if self.take() != Token::RParen {
            return Err(self.unsupported("`format!` sin cerrar"));
        }
        format_values(&format, &positional, &named, values)
            .map(Value::Str)
            .map_err(|reason| self.unsupported(reason))
    }
}

fn precedence(operator: &str) -> Option<(u8, bool)> {
    Some(match operator {
        "||" => (1, false),
        "&&" => (2, false),
        "==" | "!=" | "<" | "<=" | ">" | ">=" => (3, false),
        "+" | "-" => (4, false),
        "*" | "/" | "%" => (5, false),
        _ => return None,
    })
}

fn apply_binary(operator: &str, left: Value, right: Value) -> Result<Value, &'static str> {
    match (operator, left, right) {
        ("+", Value::Num(a), Value::Num(b)) => Ok(Value::Num(a + b)),
        ("-", Value::Num(a), Value::Num(b)) => Ok(Value::Num(a - b)),
        ("*", Value::Num(a), Value::Num(b)) => Ok(Value::Num(a * b)),
        ("/", Value::Num(_), Value::Num(0.0)) | ("%", Value::Num(_), Value::Num(0.0)) => {
            Err("división o resto por cero")
        }
        ("/", Value::Num(a), Value::Num(b)) => Ok(Value::Num(a / b)),
        ("%", Value::Num(a), Value::Num(b)) => Ok(Value::Num(a % b)),
        ("+", Value::Str(mut a), Value::Str(b)) => {
            a.push_str(&b);
            Ok(Value::Str(a))
        }
        ("&&", Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(a && b)),
        ("||", Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(a || b)),
        ("==" | "!=", a, b) => {
            if !same_value_kind(&a, &b) {
                return Err("comparación entre tipos incompatibles");
            }
            let equal = values_equal(&a, &b);
            Ok(Value::Bool(if operator == "==" { equal } else { !equal }))
        }
        ("<", Value::Num(a), Value::Num(b)) => Ok(Value::Bool(a < b)),
        ("<=", Value::Num(a), Value::Num(b)) => Ok(Value::Bool(a <= b)),
        (">", Value::Num(a), Value::Num(b)) => Ok(Value::Bool(a > b)),
        (">=", Value::Num(a), Value::Num(b)) => Ok(Value::Bool(a >= b)),
        ("<", Value::Str(a), Value::Str(b)) => Ok(Value::Bool(a < b)),
        ("<=", Value::Str(a), Value::Str(b)) => Ok(Value::Bool(a <= b)),
        (">", Value::Str(a), Value::Str(b)) => Ok(Value::Bool(a > b)),
        (">=", Value::Str(a), Value::Str(b)) => Ok(Value::Bool(a >= b)),
        _ => Err("operandos de tipos incompatibles"),
    }
}

fn apply_method(receiver: Value, method: &str, args: &[Value]) -> Result<Value, &'static str> {
    let no_args = args.is_empty();
    match (method, receiver) {
        ("clone" | "get", value) if no_args => Ok(value),
        ("len" | "is_empty", value) if no_args && decode_internal(&value).is_some() => {
            let Some((kind, items)) = decode_internal(&value) else {
                unreachable!();
            };
            if kind != "vec" {
                return Err("`.len()`/`.is_empty()` requiere String o Vec");
            }
            if method == "len" {
                Ok(Value::Num(items.len() as f64))
            } else {
                Ok(Value::Bool(items.is_empty()))
            }
        }
        ("contains", value) if args.len() == 1 && decode_internal(&value).is_some() => {
            let Some(("vec", items)) = decode_internal(&value) else {
                return Err("`.contains()` requiere String o Vec");
            };
            Ok(Value::Bool(
                items.iter().any(|item| values_equal(item, &args[0])),
            ))
        }
        ("to_string", Value::Str(value)) if no_args => Ok(Value::Str(value)),
        ("to_string", Value::Num(value)) if no_args => Ok(Value::Str(value.to_string())),
        ("to_string", Value::Bool(value)) if no_args => Ok(Value::Str(value.to_string())),
        ("to_uppercase", Value::Str(value)) if no_args => Ok(Value::Str(value.to_uppercase())),
        ("to_lowercase", Value::Str(value)) if no_args => Ok(Value::Str(value.to_lowercase())),
        ("trim", Value::Str(value)) if no_args => Ok(Value::Str(value.trim().to_owned())),
        ("len", Value::Str(value)) if no_args => Ok(Value::Num(value.len() as f64)),
        ("is_empty", Value::Str(value)) if no_args => Ok(Value::Bool(value.is_empty())),
        ("contains", Value::Str(value)) if args.len() == 1 => match &args[0] {
            Value::Str(needle) => Ok(Value::Bool(value.contains(needle))),
            _ => Err("`str::contains` requiere un patrón de texto"),
        },
        ("starts_with", Value::Str(value)) if args.len() == 1 => match &args[0] {
            Value::Str(prefix) => Ok(Value::Bool(value.starts_with(prefix))),
            _ => Err("`str::starts_with` requiere texto"),
        },
        ("get", value) if args.len() == 1 => {
            let index = numeric_index(&args[0])?;
            let Some(("vec", items)) = decode_internal(&value) else {
                return Err("`Vec::get()` requiere una secuencia registrada");
            };
            Ok(option(items.get(index).cloned()))
        }
        ("is_some" | "is_none", value) if no_args => {
            let Some(("option", items)) = decode_internal(&value) else {
                return Err("`.is_some()`/`.is_none()` requiere Option registrado");
            };
            let some = !items.is_empty();
            Ok(Value::Bool(if method == "is_some" { some } else { !some }))
        }
        ("unwrap_or", value) if args.len() == 1 => {
            let Some(("option", items)) = decode_internal(&value) else {
                return Err("`.unwrap_or()` requiere Option registrado");
            };
            match items.into_iter().next() {
                Some(value) if same_value_kind(&value, &args[0]) => Ok(value),
                Some(_) => Err("el valor de respaldo de `Option::unwrap_or()` tiene otro tipo"),
                None => Ok(args[0].clone()),
            }
        }
        ("abs", Value::Num(value)) if no_args => Ok(Value::Num(value.abs())),
        ("round", Value::Num(value)) if no_args => Ok(Value::Num(value.round())),
        ("floor", Value::Num(value)) if no_args => Ok(Value::Num(value.floor())),
        ("ceil", Value::Num(value)) if no_args => Ok(Value::Num(value.ceil())),
        ("min" | "max", Value::Num(value)) if args.len() == 1 => match args[0] {
            Value::Num(other) if method == "min" => Ok(Value::Num(value.min(other))),
            Value::Num(other) => Ok(Value::Num(value.max(other))),
            _ => Err("`.min()`/`.max()` requiere un número"),
        },
        ("min" | "max", Value::Str(value)) if args.len() == 1 => match &args[0] {
            Value::Str(other) if method == "min" => Ok(Value::Str(value.min(other.clone()))),
            Value::Str(other) => Ok(Value::Str(value.max(other.clone()))),
            _ => Err("`.min()`/`.max()` requiere texto"),
        },
        _ => Err(match method {
            "clone" | "to_string" | "len" | "is_empty" | "get" | "to_uppercase"
            | "to_lowercase" | "trim" | "contains" | "starts_with" | "unwrap_or" | "is_some"
            | "is_none" | "abs" | "min" | "max" | "round" | "floor" | "ceil" => {
                "cantidad de argumentos o tipo incompatible para el método"
            }
            _ => "método no admitido (solo se permiten métodos de lectura del subconjunto)",
        }),
    }
}

fn field(value: Value, member: &str) -> Result<Value, &'static str> {
    let Some(("tuple", items)) = decode_internal(&value) else {
        return Err("campo de tupla no disponible en los valores enlazados");
    };
    let index = member
        .parse::<usize>()
        .map_err(|_| "solo se admiten campos numéricos de tuplas")?;
    items
        .get(index)
        .cloned()
        .ok_or("índice de tupla fuera de rango")
}

fn index_value(value: Value, index: Value) -> Result<Value, &'static str> {
    let index = numeric_index(&index)?;
    let Some(("vec", values)) = decode_internal(&value) else {
        return Err("la indexación `[i]` solo se admite para Vec/tuplas registradas");
    };
    values
        .get(index)
        .cloned()
        .ok_or("índice fuera de rango para la secuencia")
}

fn numeric_index(value: &Value) -> Result<usize, &'static str> {
    match value {
        Value::Num(value)
            if value.is_finite()
                && value.fract() == 0.0
                && (0.0..=usize::MAX as f64).contains(value) =>
        {
            Ok(*value as usize)
        }
        _ => Err("el índice debe ser un entero no negativo"),
    }
}

fn encode_tuple(items: Vec<Value>) -> Value {
    let Value::Str(value) = internal_container("tuple", items) else {
        unreachable!()
    };
    Value::Str(value)
}

fn cast(value: Value, target: &str) -> Result<Value, &'static str> {
    let Value::Num(number) = value else {
        return Err("los casts `as` solo admiten valores numéricos");
    };
    let result = match target {
        "f64" => number,
        "f32" => (number as f32) as f64,
        "i8" => (number as i8) as f64,
        "i16" => (number as i16) as f64,
        "i32" => (number as i32) as f64,
        "i64" => (number as i64) as f64,
        "i128" => (number as i128) as f64,
        "isize" => (number as isize) as f64,
        "u8" => (number as u8) as f64,
        "u16" => (number as u16) as f64,
        "u32" => (number as u32) as f64,
        "u64" => (number as u64) as f64,
        "u128" => (number as u128) as f64,
        "usize" => (number as usize) as f64,
        _ => return Err("tipo de cast no admitido; se requiere un tipo numérico primitivo"),
    };
    Ok(Value::Num(result))
}

fn values_equal(left: &Value, right: &Value) -> bool {
    match (decode_internal(left), decode_internal(right)) {
        (Some((left_kind, left_items)), Some((right_kind, right_items))) => {
            left_kind == right_kind && left_items == right_items
        }
        _ => left == right,
    }
}

fn same_value_kind(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Num(_), Value::Num(_)) | (Value::Bool(_), Value::Bool(_)) => true,
        (Value::Str(left), Value::Str(right)) => {
            match (decode_internal_string(left), decode_internal_string(right)) {
                (Some((left_kind, _)), Some((right_kind, _))) => left_kind == right_kind,
                (Some(_), None) | (None, Some(_)) => false,
                (None, None) => true,
            }
        }
        _ => false,
    }
}

fn pattern_matches(pattern: &Value, value: &Value) -> bool {
    values_equal(pattern, value)
}

fn debug_value(value: &Value) -> String {
    match value {
        Value::Num(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Str(value) if value.starts_with(&format!("{INTERNAL_PREFIX}enum:")) => value
            .strip_prefix(&format!("{INTERNAL_PREFIX}enum:"))
            .unwrap_or(value)
            .to_owned(),
        Value::Str(value) => format!("{value:?}"),
    }
}

fn display_value(value: &Value) -> String {
    match value {
        Value::Num(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Str(value) if value.starts_with(&format!("{INTERNAL_PREFIX}enum:")) => value
            .strip_prefix(&format!("{INTERNAL_PREFIX}enum:"))
            .unwrap_or(value)
            .to_owned(),
        Value::Str(value) => value.clone(),
    }
}

fn render_value(value: &Value, spec: &str) -> Result<String, &'static str> {
    let debug = spec == "?";
    let (align, width, precision) = parse_format_spec(if debug { "" } else { spec })?;
    let mut rendered = if debug {
        if decode_internal(value).is_some() {
            return Err("`{:?}` solo se admite para valores escalares simples");
        }
        match value {
            Value::Num(number) => format!("{number:?}"),
            _ => debug_value(value),
        }
    } else {
        match (value, precision) {
            (Value::Num(number), Some(precision)) => format!("{number:.precision$}"),
            (Value::Str(text), Some(precision)) => text.chars().take(precision).collect::<String>(),
            _ => display_value(value),
        }
    };
    if let Some(width) = width {
        let chars = rendered.chars().count();
        if chars < width {
            let padding = width - chars;
            match align {
                '<' => rendered.push_str(&" ".repeat(padding)),
                '^' => {
                    let left = padding / 2;
                    rendered = format!(
                        "{}{}{}",
                        " ".repeat(left),
                        rendered,
                        " ".repeat(padding - left)
                    );
                }
                _ => rendered = format!("{}{}", " ".repeat(padding), rendered),
            }
        }
    }
    Ok(rendered)
}

fn parse_format_spec(spec: &str) -> Result<(char, Option<usize>, Option<usize>), &'static str> {
    if spec.is_empty() {
        return Ok(('>', None, None));
    }
    let mut rest = spec;
    let mut align = '>';
    if let Some(first) = rest.chars().next()
        && matches!(first, '<' | '>' | '^')
    {
        align = first;
        rest = &rest[first.len_utf8()..];
    }
    let (width_text, precision) = if let Some((width, precision)) = rest.split_once('.') {
        (width, Some(precision))
    } else {
        (rest, None)
    };
    if !width_text.chars().all(|ch| ch.is_ascii_digit())
        || precision.is_some_and(|text| !text.chars().all(|ch| ch.is_ascii_digit()))
    {
        return Err("especificador de `format!` no admitido; use alineación y precisión simples");
    }
    let width = if width_text.is_empty() {
        None
    } else {
        Some(
            width_text
                .parse()
                .map_err(|_| "ancho de formato inválido")?,
        )
    };
    let precision = precision
        .map(|text| text.parse().map_err(|_| "precisión de formato inválida"))
        .transpose()?;
    Ok((align, width, precision))
}

fn format_values(
    format: &str,
    positional: &[Value],
    named: &HashMap<String, Value>,
    bindings: &HashMap<String, Value>,
) -> Result<String, &'static str> {
    let mut output = String::new();
    let mut chars = format.chars().peekable();
    let mut positional_index = 0;
    let mut used_positional = vec![false; positional.len()];
    while let Some(character) = chars.next() {
        match character {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                output.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                output.push('}');
            }
            '{' => {
                let mut field = String::new();
                let mut closed = false;
                if chars.peek() == Some(&'}') {
                    chars.next();
                    closed = true;
                } else {
                    for next in chars.by_ref() {
                        if next == '}' {
                            closed = true;
                            break;
                        }
                        field.push(next);
                    }
                }
                if !closed {
                    return Err("placeholder `format!` sin cerrar");
                }
                let (key, spec) = field.split_once(':').unwrap_or((&field, ""));
                let value = if key.is_empty() {
                    let index = positional_index;
                    positional_index += 1;
                    let value = positional
                        .get(index)
                        .ok_or("faltan argumentos para `format!`")?;
                    used_positional[index] = true;
                    value
                } else if let Ok(index) = key.parse::<usize>() {
                    let used = used_positional
                        .get_mut(index)
                        .ok_or("índice posicional fuera de rango en `format!`")?;
                    *used = true;
                    positional
                        .get(index)
                        .ok_or("índice posicional fuera de rango en `format!`")?
                } else {
                    named
                        .get(key)
                        .or_else(|| bindings.get(key))
                        .ok_or("nombre de placeholder sin argumento en `format!`")?
                };
                output.push_str(&render_value(value, spec)?);
            }
            '}' => return Err("`}` sin escape en `format!`"),
            other => output.push(other),
        }
    }
    if used_positional.iter().any(|used| !used) {
        return Err("sobran argumentos posicionales en `format!`");
    }
    Ok(output)
}

fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let chars = source.char_indices().collect::<Vec<_>>();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let (start, ch) = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch == '"' {
            index += 1;
            let mut text = String::new();
            let mut closed = false;
            while index < chars.len() {
                let current = chars[index].1;
                index += 1;
                match current {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => {
                        let Some((_, escaped)) = chars.get(index) else {
                            return Err(format!(
                                "expresión fuera del subconjunto: escape incompleto ({source:?})"
                            ));
                        };
                        index += 1;
                        text.push(match escaped {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            '0' => '\0',
                            '\\' => '\\',
                            '"' => '"',
                            other => {
                                return Err(format!(
                                    "expresión fuera del subconjunto: escape `\\{other}` ({source:?})"
                                ));
                            }
                        });
                    }
                    other => text.push(other),
                }
            }
            if !closed {
                return Err(format!(
                    "expresión fuera del subconjunto: literal de texto sin cerrar ({source:?})"
                ));
            }
            tokens.push(Token::String(text));
            continue;
        }
        if ch.is_ascii_digit() {
            let mut end = index;
            while end < chars.len() && (chars[end].1.is_ascii_digit() || chars[end].1 == '_') {
                end += 1;
            }
            if end + 1 < chars.len() && chars[end].1 == '.' && chars[end + 1].1.is_ascii_digit() {
                end += 1;
                while end < chars.len() && (chars[end].1.is_ascii_digit() || chars[end].1 == '_') {
                    end += 1;
                }
            }
            if end < chars.len() && matches!(chars[end].1, 'e' | 'E') {
                end += 1;
                if end < chars.len() && matches!(chars[end].1, '+' | '-') {
                    end += 1;
                }
                let exponent_start = end;
                while end < chars.len() && (chars[end].1.is_ascii_digit() || chars[end].1 == '_') {
                    end += 1;
                }
                if end == exponent_start {
                    return Err(format!(
                        "expresión fuera del subconjunto: exponente inválido ({source:?})"
                    ));
                }
            }
            let text = &source[start..chars.get(end).map_or(source.len(), |(offset, _)| *offset)];
            if chars
                .get(end)
                .is_some_and(|(_, next)| next.is_ascii_alphabetic())
            {
                return Err(format!(
                    "expresión fuera del subconjunto: sufijo numérico no admitido en `{text}` ({source:?})"
                ));
            }
            let parsed = text.replace('_', "").parse::<f64>().map_err(|_| {
                format!("expresión fuera del subconjunto: número `{text}` ({source:?})")
            })?;
            tokens.push(Token::Number(parsed));
            index = end;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let mut end = index + 1;
            while end < chars.len() && (chars[end].1.is_ascii_alphanumeric() || chars[end].1 == '_')
            {
                end += 1;
            }
            let name = source[start..chars.get(end).map_or(source.len(), |(offset, _)| *offset)]
                .to_owned();
            tokens.push(Token::Ident(name));
            index = end;
            continue;
        }
        let rest = &source[start..];
        let multi = [
            ("&&", Token::Op("&&")),
            ("||", Token::Op("||")),
            ("==", Token::Op("==")),
            ("!=", Token::Op("!=")),
            ("<=", Token::Op("<=")),
            (">=", Token::Op(">=")),
            ("=>", Token::FatArrow),
            ("::", Token::ColonColon),
        ]
        .into_iter()
        .find(|(operator, _)| rest.starts_with(operator));
        if let Some((operator, token)) = multi {
            tokens.push(token);
            index += operator.chars().count();
            continue;
        }
        let (token, width) = match ch {
            '+' => (Token::Op("+"), 1),
            '-' => (Token::Op("-"), 1),
            '*' => (Token::Op("*"), 1),
            '/' => (Token::Op("/"), 1),
            '%' => (Token::Op("%"), 1),
            '<' => (Token::Op("<"), 1),
            '>' => (Token::Op(">"), 1),
            '!' => (Token::Bang, 1),
            '&' => (Token::Amp, 1),
            '.' => (Token::Dot, 1),
            '=' => (Token::Eq, 1),
            '(' => (Token::LParen, 1),
            ')' => (Token::RParen, 1),
            '{' => (Token::LBrace, 1),
            '}' => (Token::RBrace, 1),
            '[' => (Token::LBracket, 1),
            ']' => (Token::RBracket, 1),
            ',' => (Token::Comma, 1),
            _ => {
                return Err(format!(
                    "expresión fuera del subconjunto: construcción no admitida `{ch}` ({source:?})"
                ));
            }
        };
        tokens.push(token);
        index += width;
    }
    tokens.push(Token::Eof);
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    use super::referenced_paths;
    use super::{INTERNAL_PREFIX, Value, evaluate, option, sequence};
    use std::collections::HashMap;

    trait ToHotValue {
        fn to_hot_value(self) -> Value;
    }

    impl ToHotValue for bool {
        fn to_hot_value(self) -> Value {
            Value::Bool(self)
        }
    }

    impl ToHotValue for String {
        fn to_hot_value(self) -> Value {
            Value::Str(self)
        }
    }

    impl ToHotValue for &str {
        fn to_hot_value(self) -> Value {
            Value::Str(self.to_owned())
        }
    }

    fn option_value(available: bool) -> Option<i32> {
        available.then_some(7)
    }

    macro_rules! numeric_values {
        ($($ty:ty),* $(,)?) => {$(
            impl ToHotValue for $ty {
                fn to_hot_value(self) -> Value {
                    Value::Num(self as f64)
                }
            }
        )*};
    }

    numeric_values!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64);

    macro_rules! equivalent {
        ($expression:expr, $bindings:expr) => {{
            let rust_value = ($expression).to_hot_value();
            let source = stringify!($expression);
            assert_eq!(evaluate(source, &$bindings), Ok(rust_value), "{source}");
        }};
    }

    fn bindings() -> HashMap<String, Value> {
        HashMap::from([
            ("model.count".into(), Value::Num(4.0)),
            ("model.enabled".into(), Value::Bool(true)),
            ("model.name".into(), Value::Str("Ada".into())),
        ])
    }

    #[test]
    fn evalua_aritmetica_comparaciones_if_y_format() {
        let values = bindings();
        assert_eq!(
            evaluate("model.count * 2 + 1", &values),
            Ok(Value::Num(9.0))
        );
        assert_eq!(
            evaluate(
                "if model.enabled && model.count >= 4 { \"sí\" } else { \"no\" }",
                &values
            ),
            Ok(Value::Str("sí".into()))
        );
        assert_eq!(
            evaluate("format!(\"{}: {}\", model.name, model.count)", &values),
            Ok(Value::Str("Ada: 4".into()))
        );
        assert_eq!(
            evaluate("\"hola \" + model.name", &values),
            Ok(Value::Str("hola Ada".into()))
        );
    }

    #[test]
    fn metodos_de_lectura_de_escalar_quedan_hot() {
        let values = bindings();
        for (source, expected) in [
            ("model.name.clone()", Value::Str("Ada".into())),
            ("model.name.to_string()", Value::Str("Ada".into())),
            ("model.name.to_uppercase()", Value::Str("ADA".into())),
            ("model.name.to_lowercase()", Value::Str("ada".into())),
            ("\"  Ada  \".trim()", Value::Str("Ada".into())),
            ("model.name.len()", Value::Num(3.0)),
            ("model.name.is_empty()", Value::Bool(false)),
            ("model.name.contains(\"d\")", Value::Bool(true)),
            ("model.name.starts_with(\"A\")", Value::Bool(true)),
            ("model.enabled.to_string()", Value::Str("true".into())),
            ("(-4.5).abs().round()", Value::Num(5.0)),
            ("2.4.floor() + 2.4.ceil()", Value::Num(5.0)),
            ("3.0.min(2.0).max(4.0)", Value::Num(4.0)),
            ("2.3 as i32", Value::Num(2.0)),
            ("model.count.get().clone()", Value::Num(4.0)),
        ] {
            assert_eq!(evaluate(source, &values), Ok(expected), "{source}");
        }
    }

    #[test]
    fn formatos_nombrados_especificadores_y_escapes() {
        let mut values = bindings();
        values.insert("name".into(), Value::Str("Ada".into()));
        assert_eq!(
            evaluate(
                "format!(\"{name} {count:.2} {{ok}}\", name = model.name, count = model.count)",
                &values
            ),
            Ok(Value::Str("Ada 4.00 {ok}".into()))
        );
        assert_eq!(
            evaluate("format!(\"{:>5} {:?}\", model.count, model.name)", &values),
            Ok(Value::Str("    4 \"Ada\"".into()))
        );
        assert_eq!(
            evaluate("format!(\"{name}\")", &values),
            Ok(Value::Str("Ada".into()))
        );
        assert_eq!(
            evaluate("format!(\"{0} {0}\", model.name)", &values),
            Ok(Value::Str("Ada Ada".into()))
        );
    }

    #[test]
    fn secuencias_opciones_tuplas_match_e_indices_con_guardas() {
        let values = HashMap::from([
            (
                "items".into(),
                sequence([
                    Value::Str("uno".into()),
                    Value::Str("dos".into()),
                    Value::Str("tres".into()),
                ]),
            ),
            ("maybe".into(), option(Some(Value::Num(7.0)))),
            ("missing".into(), option(None)),
            (
                "pair".into(),
                super::encode_tuple(vec![Value::Num(3.0), Value::Bool(true)]),
            ),
            (
                "state".into(),
                Value::Str(format!("{INTERNAL_PREFIX}enum:State::Ready")),
            ),
        ]);
        assert_eq!(evaluate("items.len()", &values), Ok(Value::Num(3.0)));
        assert_eq!(
            evaluate("items.is_empty()", &values),
            Ok(Value::Bool(false))
        );
        assert_eq!(
            evaluate("items.contains(\"dos\")", &values),
            Ok(Value::Bool(true))
        );
        assert_eq!(evaluate("items[1]", &values), Ok(Value::Str("dos".into())));
        assert_eq!(
            evaluate("items.get(9).is_none()", &values),
            Ok(Value::Bool(true))
        );
        assert!(
            evaluate("items[9]", &values)
                .unwrap_err()
                .contains("fuera de rango")
        );
        assert_eq!(evaluate("pair.0", &values), Ok(Value::Num(3.0)));
        assert_eq!(evaluate("pair.1", &values), Ok(Value::Bool(true)));
        assert_eq!(evaluate("maybe.is_some()", &values), Ok(Value::Bool(true)));
        assert_eq!(evaluate("maybe.unwrap_or(9)", &values), Ok(Value::Num(7.0)));
        assert_eq!(
            evaluate("missing.unwrap_or(9)", &values),
            Ok(Value::Num(9.0))
        );
        assert_eq!(
            evaluate("None.unwrap_or(\"vacío\")", &values),
            Ok(Value::Str("vacío".into()))
        );
        assert_eq!(
            evaluate("missing.is_none()", &values),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            evaluate("match missing { None => \"none\", _ => \"some\" }", &values),
            Ok(Value::Str("none".into()))
        );
        assert_eq!(
            evaluate(
                "match state { State::Ready => \"ready\", _ => \"other\" }",
                &values
            ),
            Ok(Value::Str("ready".into()))
        );
        assert_eq!(
            evaluate(
                "match true { false => \"no\", true => \"yes\", _ => \"?\" }",
                &values
            ),
            Ok(Value::Str("yes".into()))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn paths_referenciados_omiten_metodos_y_nombres_de_formato() {
        assert_eq!(
            referenced_paths("format!(\"{name}\", name = model.name.clone())").unwrap(),
            ["model.name"]
        );
        assert_eq!(
            referenced_paths("match state { State::Ready => \"ready\", _ => \"other\" }").unwrap(),
            ["state"]
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn rutas_del_parser_hot_coinciden_con_la_extraccion_con_syn() {
        let cases = [
            ("it.nombre", vec!["it.nombre"]),
            ("titulo", vec!["titulo"]),
            ("it.nombre.clone()", vec!["it.nombre"]),
            (
                r#"format!("{} {}", it.nombre.clone(), titulo.trim())"#,
                vec!["it.nombre", "titulo"],
            ),
            (r#"format!("{name}")"#, vec!["name"]),
            (
                r#"format!("{name}", name = model.nombre.clone())"#,
                vec!["model.nombre"],
            ),
            (
                r#"match estado { Estado::Activo => it.nombre, _ => titulo }"#,
                vec!["estado", "it.nombre", "titulo"],
            ),
            ("String::from(model.nombre)", vec!["model.nombre"]),
            ("model.edad as f64", vec!["model.edad"]),
            ("items[indice]", vec!["items", "indice"]),
        ];

        for (source, expected) in cases {
            let syn_paths = ui_view::expression_paths(source).unwrap();
            let hot_paths = referenced_paths(source).unwrap();
            assert_eq!(syn_paths, expected, "expression_paths: {source}");
            assert_eq!(hot_paths, syn_paths, "referenced_paths: {source}");
        }
    }

    #[test]
    fn interprete_coincide_con_expresiones_compiladas_por_rust() {
        struct Model {
            count: engine::state::Signal<i32>,
            enabled: bool,
            name: String,
        }
        let model = Model {
            count: engine::state::Signal::new(4),
            enabled: true,
            name: "Ada".into(),
        };
        let items = Vec::from(["uno".to_string(), "dos".to_string()]);
        let needle = "dos".to_string();
        let maybe = option_value(true);
        let missing = option_value(false);
        let pair = (3_i32, true);
        let state = "Ready";
        let name = model.name.clone();
        let fallback = "faltante".to_string();
        let lower_bound = 1_i32;
        let upper_bound = 10_i32;
        let bindings = HashMap::from([
            ("model.count".into(), Value::Num(model.count.get() as f64)),
            ("model.enabled".into(), Value::Bool(model.enabled)),
            ("model.name".into(), Value::Str(model.name.clone())),
            ("needle".into(), Value::Str(needle.clone())),
            (
                "items".into(),
                sequence(items.iter().cloned().map(Value::Str)),
            ),
            ("maybe".into(), option(Some(Value::Num(7.0)))),
            ("missing".into(), option(None)),
            (
                "pair".into(),
                super::encode_tuple(vec![Value::Num(pair.0 as f64), Value::Bool(pair.1)]),
            ),
            ("state".into(), Value::Str(state.into())),
            ("name".into(), Value::Str(name.clone())),
            ("fallback".into(), Value::Str(fallback.clone())),
            ("lower_bound".into(), Value::Num(lower_bound as f64)),
            ("upper_bound".into(), Value::Num(upper_bound as f64)),
        ]);

        equivalent!(model.name.clone(), bindings);
        equivalent!(model.name.to_uppercase(), bindings);
        equivalent!(model.name.to_lowercase(), bindings);
        equivalent!(model.name.trim().to_string(), bindings);
        equivalent!(model.name.contains("d"), bindings);
        equivalent!(model.name.starts_with("A"), bindings);
        equivalent!(model.name.len(), bindings);
        equivalent!(
            model.count.get().abs().min(upper_bound).max(lower_bound),
            bindings
        );
        equivalent!(model.count.get() as f32, bindings);
        equivalent!(model.enabled.to_string(), bindings);
        equivalent!(format!("{:?}", model.enabled), bindings);
        equivalent!(model.count.get(), bindings);
        equivalent!(items.len(), bindings);
        equivalent!(items.is_empty(), bindings);
        equivalent!(items.contains(&needle), bindings);
        equivalent!(items[1].clone(), bindings);
        equivalent!(items.get(1).unwrap_or(&fallback).clone(), bindings);
        equivalent!(items.get(1).is_some(), bindings);
        equivalent!(maybe.unwrap_or(9), bindings);
        equivalent!(missing.unwrap_or(9), bindings);
        equivalent!(maybe.is_some(), bindings);
        equivalent!(missing.is_none(), bindings);
        equivalent!(pair.0, bindings);
        equivalent!(
            format!(
                "{name} {:.2} {:>5} {:?}",
                model.count.get() as f64,
                model.count.get(),
                model.name,
                name = model.name
            ),
            bindings
        );
        equivalent!(format!("{name}!"), bindings);
        equivalent!(
            match state {
                "Ready" => "ready",
                _ => "other",
            },
            bindings
        );
        equivalent!(
            if model.enabled && model.count.get() >= 4 {
                "yes"
            } else {
                "no"
            },
            bindings
        );
    }

    #[test]
    fn rechaza_rust_arbitrario_y_reporta_el_motivo() {
        let error = evaluate("model.name.unknown()", &bindings()).unwrap_err();
        assert!(error.contains("expresión fuera del subconjunto"));
        assert!(error.contains("método no admitido"));
        assert!(
            evaluate("p.otro_nombre.clone()", &HashMap::new())
                .unwrap_err()
                .contains("ruta no enlazada")
        );
    }

    #[test]
    fn rechaza_sufijos_y_comparaciones_entre_tipos() {
        let values = bindings();
        assert!(
            evaluate("1u32", &values)
                .unwrap_err()
                .contains("sufijo numérico")
        );
        assert!(
            evaluate("model.enabled == model.count", &values)
                .unwrap_err()
                .contains("tipos incompatibles")
        );
    }
}
