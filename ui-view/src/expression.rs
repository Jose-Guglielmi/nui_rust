//! Extracción compartida de rutas usadas por expresiones de `view!`.
//!
//! El macro y `uidectl` usan esta función para derivar el mismo conjunto de
//! rutas compiladas del IR fuente. No intenta validar ni ejecutar la expresión;
//! esa tarea corresponde al intérprete acotado del runtime.

use syn::Expr;

/// Devuelve las rutas de datos encontradas en una expresión, en orden y sin
/// duplicados. Incluye capturas implícitas de `format!`; los nombres de métodos,
/// funciones y variantes de patrones no son rutas.
pub fn expression_paths(source: &str) -> Result<Vec<String>, String> {
    let expression = syn::parse_str::<Expr>(source).map_err(|error| error.to_string())?;
    let mut paths = Vec::new();
    visit(&expression, &mut paths);
    Ok(paths)
}

fn simple_path(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Path(path) if path.qself.is_none() && path.path.leading_colon.is_none() => {
            let segments = path.path.segments.iter().collect::<Vec<_>>();
            if segments
                .iter()
                .any(|segment| !matches!(segment.arguments, syn::PathArguments::None))
            {
                return None;
            }
            Some(
                segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("."),
            )
        }
        Expr::Field(field) => {
            let syn::Member::Named(member) = &field.member else {
                return None;
            };
            Some(format!("{}.{}", simple_path(&field.base)?, member))
        }
        Expr::Paren(paren) => simple_path(&paren.expr),
        Expr::Group(group) => simple_path(&group.expr),
        _ => None,
    }
}

fn is_reserved_path(path: &str) -> bool {
    matches!(path, "true" | "false" | "None" | "Some")
        || ["std.", "core.", "alloc."]
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

fn push(path: String, paths: &mut Vec<String>) {
    if !is_reserved_path(&path) && !paths.contains(&path) {
        paths.push(path);
    }
}

fn visit(expression: &Expr, paths: &mut Vec<String>) {
    if let Some(path) = simple_path(expression) {
        push(path, paths);
        return;
    }

    match expression {
        Expr::Binary(binary) => {
            visit(&binary.left, paths);
            visit(&binary.right, paths);
        }
        Expr::Unary(unary) => visit(&unary.expr, paths),
        Expr::Reference(reference) => visit(&reference.expr, paths),
        Expr::Cast(cast) => visit(&cast.expr, paths),
        Expr::MethodCall(call) => {
            visit(&call.receiver, paths);
            for argument in &call.args {
                visit(argument, paths);
            }
        }
        Expr::Call(call) => {
            // La función no es un valor enlazado. Sus argumentos sí pueden
            // contener rutas si la expresión será rechazada o transformada.
            for argument in &call.args {
                visit(argument, paths);
            }
        }
        Expr::Assign(assignment) => visit(&assignment.right, paths),
        Expr::If(if_expression) => {
            visit(&if_expression.cond, paths);
            if let Some(syn::Stmt::Expr(expression, None)) = if_expression.then_branch.stmts.last()
            {
                visit(expression, paths);
            }
            if let Some((_, expression)) = &if_expression.else_branch {
                visit(expression, paths);
            }
        }
        Expr::Macro(mac) if mac.mac.path.is_ident("format") => {
            use syn::parse::Parser;
            let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
            if let Ok(arguments) = parser.parse2(mac.mac.tokens.clone()) {
                let explicit_names = arguments
                    .iter()
                    .skip(1)
                    .filter_map(named_format_argument)
                    .collect::<std::collections::HashSet<_>>();
                if let Some(Expr::Lit(literal)) = arguments.first()
                    && let syn::Lit::Str(format) = &literal.lit
                {
                    for capture in format_capture_names(&format.value()) {
                        if !explicit_names.contains(capture.as_str()) {
                            push(capture, paths);
                        }
                    }
                }
                for argument in arguments.iter().skip(1) {
                    visit(argument, paths);
                }
            }
        }
        Expr::Match(match_expression) => {
            visit(&match_expression.expr, paths);
            for arm in &match_expression.arms {
                visit(&arm.body, paths);
            }
        }
        Expr::Field(field) => visit(&field.base, paths),
        Expr::Index(index) => {
            visit(&index.expr, paths);
            visit(&index.index, paths);
        }
        Expr::Block(block) => {
            if let Some(syn::Stmt::Expr(expression, None)) = block.block.stmts.last() {
                visit(expression, paths);
            }
        }
        Expr::Lit(_) => {}
        // Tuplas, secuencias y otros grupos expresivos se recorren mediante
        // `syn` sin promover nombres de patrones a rutas de datos.
        Expr::Array(array) => {
            for element in &array.elems {
                visit(element, paths);
            }
        }
        Expr::Tuple(tuple) => {
            for element in &tuple.elems {
                visit(element, paths);
            }
        }
        _ => {}
    }
}

fn named_format_argument(expression: &Expr) -> Option<String> {
    let Expr::Assign(assignment) = expression else {
        return None;
    };
    let Expr::Path(path) = &*assignment.left else {
        return None;
    };
    (path.qself.is_none() && path.path.segments.len() == 1)
        .then(|| path.path.segments[0].ident.to_string())
}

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

#[cfg(test)]
mod tests {
    use super::expression_paths;

    #[test]
    fn extrae_rutas_de_receptores_y_capturas_sin_nombres_de_metodo() {
        assert_eq!(
            expression_paths(r#"format!("{} {}", it.nombre.to_uppercase(), titulo.trim())"#)
                .unwrap(),
            ["it.nombre", "titulo"]
        );
    }

    #[test]
    fn no_registra_literales_ni_constructores_de_option() {
        assert_eq!(
            expression_paths(r#"if visible { Some(item.precio) } else { None }"#).unwrap(),
            ["visible", "item.precio"]
        );
    }

    #[test]
    fn formato_con_argumentos_nombrados_registra_solo_la_ruta_del_valor() {
        assert_eq!(
            expression_paths(r#"format!("{name}", name = model.name.clone())"#).unwrap(),
            ["model.name"]
        );
    }
}
