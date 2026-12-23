//! Lógica pura del documento declarativo (S1): `validate` y
//! `apply_mutation` sobre la copia autoritativa. Sin motor ni ventanas.

use ui_mcp::doc::{
    Align, Axis, DEFAULT_FONT_SIZE, DEFAULT_TEXT_COLOR, Dimension, DocError, Document, Justify,
    MAX_TREE_DEPTH, Mutation, Node, NodeKind, PaintSpec, Rgba, StyleSpec,
};

/// Documento base de los tests: root columna con header fila (texto +
/// rect) y una lista scrolleable con un item.
fn sample_document() -> Document {
    let mut root = Node::container("root", NodeKind::Column);
    root.style.padding = Some([16.0, 16.0, 16.0, 16.0]);

    let mut header = Node::container("header", NodeKind::Row);
    header.style.height = Some(Dimension::Px(48.0));
    header.style.justify = Some(Justify::SpaceBetween);
    header.style.align_items = Some(Align::Center);
    header.children.push(Node::text("title", "Panel"));
    header
        .children
        .push(Node::rect("badge", [1.0, 0.3, 0.2, 1.0], Some(6.0)));
    root.children.push(header);

    let mut list = Node::container("list", NodeKind::Column);
    list.style.scrollable = Some(true);
    list.children.push(Node::text("item", "primer elemento"));
    root.children.push(list);

    Document {
        title: Some("MCP".to_string()),
        background: Some([0.08, 0.08, 0.12, 1.0]),
        root,
    }
}

#[test]
fn default_y_sample_son_validos() {
    assert!(Document::default().validate().is_ok());
    assert!(sample_document().validate().is_ok());
}

#[test]
fn documento_minimo_round_trip_serde() {
    let doc = sample_document();
    let json = serde_json::to_string(&doc).expect("serializa");
    let back: Document = serde_json::from_str(&json).expect("deserializa");
    assert_eq!(doc, back);
}

/// Claves duplicadas en CUALQUIER nivel del árbol se rechazan (no solo en
/// hermanos directos).
#[test]
fn claves_duplicadas_en_todo_el_arbol_se_rechazan() {
    let mut doc = sample_document();
    // Nieto duplicando la clave "title" (colisión profunda).
    let list = doc
        .root
        .children
        .iter_mut()
        .find(|node| node.key == "list")
        .expect("list");
    list.children.push(Node::text("title", "clon"));
    assert_eq!(
        doc.validate(),
        Err(DocError::DuplicateKey {
            key: "title".to_string()
        })
    );
}

#[test]
fn profundidad_sobre_el_limite_se_rechaza() {
    // Cadena de MAX_TREE_DEPTH wrappers bajo la raíz: profundidad 65.
    let mut node = Node::container("deep-leaf", NodeKind::Column);
    for level in 0..MAX_TREE_DEPTH {
        let mut wrapper = Node::container(format!("deep-{level}"), NodeKind::Column);
        wrapper.children.push(node);
        node = wrapper;
    }
    let doc = Document {
        title: None,
        background: None,
        root: node,
    };
    assert!(matches!(
        doc.validate(),
        Err(DocError::DepthLimit { depth }) if depth == MAX_TREE_DEPTH + 1
    ));

    // Con UN nivel menos (raíz + 64 = límite exacto) es válido.
    let mut node = Node::container("ok-leaf", NodeKind::Column);
    for level in 0..MAX_TREE_DEPTH.saturating_sub(1) {
        let mut wrapper = Node::container(format!("ok-{level}"), NodeKind::Column);
        wrapper.children.push(node);
        node = wrapper;
    }
    let doc = Document {
        title: None,
        background: None,
        root: node,
    };
    assert!(doc.validate().is_ok(), "profundidad == límite es válida");
}

#[test]
fn dimensiones_nan_infinitas_y_negativas_se_rechazan() {
    let mut doc = sample_document();
    doc.root.style.width = Some(Dimension::Px(f32::NAN));
    assert!(matches!(
        doc.validate(),
        Err(DocError::NonFiniteDimension { .. })
    ));

    doc.root.style.width = Some(Dimension::Px(f32::INFINITY));
    assert!(matches!(
        doc.validate(),
        Err(DocError::NonFiniteDimension { .. })
    ));

    doc.root.style.width = Some(Dimension::Px(-2.5));
    assert!(matches!(
        doc.validate(),
        Err(DocError::NegativeDimension { .. })
    ));

    // padding con UN componente malo también falla.
    doc.root.style.width = None;
    doc.root.style.padding = Some([1.0, -1.0, 1.0, 1.0]);
    assert!(matches!(
        doc.validate(),
        Err(DocError::NegativeDimension { .. })
    ));

    // Porcentaje fuera de la fracción 0..1.
    doc.root.style.padding = None;
    doc.root.style.height = Some(Dimension::Percent(1.2));
    assert!(matches!(
        doc.validate(),
        Err(DocError::PercentOutOfRange { .. })
    ));
    doc.root.style.height = Some(Dimension::Percent(-0.1));
    assert!(matches!(
        doc.validate(),
        Err(DocError::NegativeDimension { .. })
    ));
}

#[test]
fn colores_nan_y_fuentes_no_positivas_se_rechazan() {
    let mut doc = sample_document();
    let bad: Rgba = [0.1, f32::NAN, 0.3, 1.0];
    doc.root.children.iter_mut().for_each(|header| {
        if header.key == "header" {
            for child in &mut header.children {
                if child.key == "badge" {
                    child.paint = PaintSpec::Solid {
                        color: bad,
                        corner_radius: None,
                    };
                }
            }
        }
    });
    assert!(matches!(
        doc.validate(),
        Err(DocError::NonFiniteColor { .. })
    ));

    // Fuente 0 o negativa.
    let mut doc = sample_document();
    let list = doc
        .root
        .children
        .iter_mut()
        .find(|node| node.key == "list")
        .expect("list");
    for child in &mut list.children {
        if let PaintSpec::Text { font_size, .. } = &mut child.paint {
            *font_size = Some(0.0);
        }
    }
    assert!(matches!(
        doc.validate(),
        Err(DocError::InvalidFontSize { .. })
    ));
}

#[test]
fn set_text_conserva_el_estilo_tipografico_previo() {
    let mut doc = sample_document();
    let list = doc
        .root
        .children
        .iter_mut()
        .find(|node| node.key == "list")
        .expect("list");
    for child in &mut list.children {
        child.paint = PaintSpec::Text {
            text: "viejo".to_string(),
            font_size: Some(20.0),
            color: Some([0.9, 0.9, 0.1, 1.0]),
            family: Some("Menlo".to_string()),
            weight: Some(600.0),
        };
    }
    doc.apply_mutation(&Mutation::SetText {
        node: "item".to_string(),
        text: "nuevo".to_string(),
    })
    .expect("set_text");
    let node = doc
        .root
        .children
        .iter()
        .find(|node| node.key == "list")
        .expect("list")
        .children
        .iter()
        .find(|node| node.key == "item")
        .expect("item");
    let PaintSpec::Text {
        text,
        font_size,
        color,
        family,
        weight,
    } = &node.paint
    else {
        panic!("item debe seguir siendo texto");
    };
    assert_eq!(text, "nuevo");
    assert_eq!(*font_size, Some(20.0), "conserva el tamaño");
    assert_eq!(*color, Some([0.9, 0.9, 0.1, 1.0]));
    assert_eq!(family.as_deref(), Some("Menlo"));
    assert_eq!(*weight, Some(600.0));

    // SetText sobre un nodo NO-texto crea un PaintSpec::Text con defaults.
    doc.apply_mutation(&Mutation::SetText {
        node: "badge".to_string(),
        text: "ahora soy texto".to_string(),
    })
    .expect("set_text sobre rect");
    let badge = doc
        .root
        .children
        .iter()
        .find(|node| node.key == "header")
        .expect("header")
        .children
        .iter()
        .find(|node| node.key == "badge")
        .expect("badge");
    assert_eq!(
        badge.paint,
        PaintSpec::Text {
            text: "ahora soy texto".to_string(),
            font_size: None,
            color: None,
            family: None,
            weight: None,
        }
    );
}

#[test]
fn set_color_en_texto_solid_y_sin_paint() {
    let mut doc = sample_document();

    // Texto: fija el tinte.
    doc.apply_mutation(&Mutation::SetColor {
        node: "item".to_string(),
        color: [0.2, 0.8, 0.2, 1.0],
    })
    .expect("set_color en texto");
    let item = find(&doc, "item");
    let PaintSpec::Text { color, .. } = &item.paint else {
        panic!("item sigue siendo texto");
    };
    assert_eq!(*color, Some([0.2, 0.8, 0.2, 1.0]));

    // Rect: fija el color, conserva corner_radius.
    doc.apply_mutation(&Mutation::SetColor {
        node: "badge".to_string(),
        color: [0.0, 0.0, 1.0, 1.0],
    })
    .expect("set_color en rect");
    let badge = find(&doc, "badge");
    let PaintSpec::Solid {
        color,
        corner_radius,
    } = &badge.paint
    else {
        panic!("badge sigue siendo solid");
    };
    assert_eq!(*color, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(*corner_radius, Some(6.0));

    // Contenedor con paint None: pasa a Solid (color sin radio).
    doc.apply_mutation(&Mutation::SetColor {
        node: "root".to_string(),
        color: [0.5, 0.5, 0.5, 1.0],
    })
    .expect("set_color en contenedor");
    let root = find(&doc, "root");
    assert_eq!(
        root.paint,
        PaintSpec::Solid {
            color: [0.5, 0.5, 0.5, 1.0],
            corner_radius: None,
        }
    );

    // Color NaN se rechaza SIN mutar.
    let before = doc.clone();
    assert!(
        doc.apply_mutation(&Mutation::SetColor {
            node: "item".to_string(),
            color: [f32::NAN, 0.0, 0.0, 1.0],
        })
        .is_err()
    );
    assert_eq!(doc, before, "el documento no cambia si la mutación falla");
}

#[test]
fn set_style_reemplaza_completo_y_valida() {
    let mut doc = sample_document();
    // Inicializador estructural (clippy field_reassign_with_default).
    let style = StyleSpec {
        direction: Some(Axis::Row),
        gap: Some(12.0),
        ..StyleSpec::default()
    };
    doc.apply_mutation(&Mutation::SetStyle {
        node: "root".to_string(),
        style: style.clone(),
    })
    .expect("set_style");
    assert_eq!(find(&doc, "root").style, style);

    // Estilo con dimensión inválida: rechazado sin mutar.
    let bad = StyleSpec {
        width: Some(Dimension::Px(-9.0)),
        ..StyleSpec::default()
    };
    let before = doc.clone();
    assert!(
        doc.apply_mutation(&Mutation::SetStyle {
            node: "root".to_string(),
            style: bad,
        })
        .is_err()
    );
    assert_eq!(doc, before);
}

#[test]
fn insert_con_indice_y_al_final() {
    let mut doc = sample_document();
    doc.apply_mutation(&Mutation::Insert {
        parent: "root".to_string(),
        index: Some(0),
        node: Node::text("first", "encabezado"),
    })
    .expect("insert en 0");
    assert_eq!(find(&doc, "root").children[0].key, "first");

    doc.apply_mutation(&Mutation::Insert {
        parent: "root".to_string(),
        index: None,
        node: Node::text("last", "pie"),
    })
    .expect("insert al final");
    // Orden completo tras first@0 + append (index None): el append añade
    // AL FINAL de [first, header, list] ⇒ [first, header, list, last].
    let keys: Vec<&str> = find(&doc, "root")
        .children
        .iter()
        .map(|node| node.key.as_str())
        .collect();
    assert_eq!(keys, vec!["first", "header", "list", "last"]);
    assert_eq!(find(&doc, "root").children.len(), 4);
    assert_eq!(find(&doc, "root").children[3].key, "last");
    assert!(doc.validate().is_ok());
}

#[test]
fn insert_errores_y_atomicidad() {
    let mut doc = sample_document();

    // Padre inexistente.
    assert_eq!(
        doc.apply_mutation(&Mutation::Insert {
            parent: "nada".to_string(),
            index: None,
            node: Node::container("x", NodeKind::Column),
        }),
        Err(DocError::KeyNotFound {
            key: "nada".to_string()
        })
    );

    // Índice fuera de rango.
    assert_eq!(
        doc.apply_mutation(&Mutation::Insert {
            parent: "root".to_string(),
            index: Some(3),
            node: Node::container("x", NodeKind::Column),
        }),
        Err(DocError::IndexOutOfRange { index: 3, len: 2 })
    );

    // Subárbol con clave duplicada contra el documento: rechazado y SIN
    // mutar (atomicidad).
    let before = doc.clone();
    assert_eq!(
        doc.apply_mutation(&Mutation::Insert {
            parent: "root".to_string(),
            index: None,
            node: Node::text("header", "duplicada"),
        }),
        Err(DocError::DuplicateKey {
            key: "header".to_string()
        })
    );
    assert_eq!(doc, before);

    // Subárbol inválido por sí mismo (NaN): rechazado sin mutar.
    let mut bad = Node::container("valido", NodeKind::Column);
    bad.style.width = Some(Dimension::Px(f32::NAN));
    assert!(
        doc.apply_mutation(&Mutation::Insert {
            parent: "root".to_string(),
            index: None,
            node: bad,
        })
        .is_err()
    );
    assert_eq!(doc, before);

    // Subárbol que excedería la profundidad: rechazado.
    let mut deep = Node::container("deep", NodeKind::Column);
    let mut cursor = Node::container("deep-leaf", NodeKind::Column);
    for level in 0..MAX_TREE_DEPTH {
        let mut wrapper = Node::container(format!("d{level}"), NodeKind::Column);
        wrapper.children.push(cursor);
        cursor = wrapper;
    }
    deep.children.push(cursor);
    assert!(matches!(
        doc.apply_mutation(&Mutation::Insert {
            parent: "root".to_string(),
            index: None,
            node: deep,
        }),
        Err(DocError::DepthLimit { .. })
    ));
    assert_eq!(doc, before, "sigue sin cambiar");
}

#[test]
fn remove_elimina_subarbol_y_root_es_protegido() {
    let mut doc = sample_document();
    doc.apply_mutation(&Mutation::Remove {
        node: "header".to_string(),
    })
    .expect("remove header");
    assert!(find_optional(&doc, "header").is_none());
    // El subárbol completo desapareció (title/badge eran hijos de header).
    assert!(find_optional(&doc, "title").is_none());
    assert!(find_optional(&doc, "badge").is_none());
    assert!(doc.validate().is_ok());

    // La raíz no se elimina.
    assert_eq!(
        doc.apply_mutation(&Mutation::Remove {
            node: "root".to_string(),
        }),
        Err(DocError::RootNotRemovable)
    );

    // Clave inexistente.
    assert_eq!(
        doc.apply_mutation(&Mutation::Remove {
            node: "fantasma".to_string(),
        }),
        Err(DocError::KeyNotFound {
            key: "fantasma".to_string()
        })
    );
}

#[test]
fn clear_vuelve_al_documento_default() {
    let mut doc = sample_document();
    doc.apply_mutation(&Mutation::Clear).expect("clear");
    assert_eq!(doc, Document::default());
    let root = find(&doc, "root");
    assert_eq!(root.kind, NodeKind::Column);
    assert!(root.children.is_empty());
}

#[test]
fn claves_inexistentes_en_settext_setcolor_setstyle() {
    let mut doc = sample_document();
    for mutation in [
        Mutation::SetText {
            node: "nope".to_string(),
            text: "x".to_string(),
        },
        Mutation::SetColor {
            node: "nope".to_string(),
            color: [0.0, 0.0, 0.0, 1.0],
        },
        Mutation::SetStyle {
            node: "nope".to_string(),
            style: StyleSpec::default(),
        },
    ] {
        assert_eq!(
            doc.apply_mutation(&mutation),
            Err(DocError::KeyNotFound {
                key: "nope".to_string()
            }),
            "{mutation:?}"
        );
    }
}

#[test]
fn weight_css_invalido_se_rechaza() {
    // Helper local: fija el weight del texto "item" y reconstruye.
    let set_weight = |doc: &mut Document, weight: Option<f32>| {
        let list = doc
            .root
            .children
            .iter_mut()
            .find(|node| node.key == "list")
            .expect("list");
        for child in &mut list.children {
            if let PaintSpec::Text { weight: slot, .. } = &mut child.paint {
                *slot = weight;
            }
        }
    };

    // 950 > 900: rechazado (el doc decía "CSS 100..=900" pero no se
    // validaba — H7).
    let mut doc = sample_document();
    set_weight(&mut doc, Some(950.0));
    assert!(matches!(
        doc.validate(),
        Err(DocError::InvalidWeight { value: 950.0 })
    ));

    // NaN también rechazado (finito requerido).
    let mut doc = sample_document();
    set_weight(&mut doc, Some(f32::NAN));
    assert!(matches!(
        doc.validate(),
        Err(DocError::InvalidWeight { .. })
    ));

    // 99 < 100: rechazado.
    let mut doc = sample_document();
    set_weight(&mut doc, Some(99.0));
    assert!(matches!(
        doc.validate(),
        Err(DocError::InvalidWeight { .. })
    ));

    // En rango: válido (y los extremos 100/900 inclusive).
    let mut doc = sample_document();
    set_weight(&mut doc, Some(700.0));
    assert!(doc.validate().is_ok());
    let mut doc = sample_document();
    set_weight(&mut doc, Some(100.0));
    assert!(doc.validate().is_ok());
    let mut doc = sample_document();
    set_weight(&mut doc, Some(900.0));
    assert!(doc.validate().is_ok());

    // None (ausente = 400 en el motor): válido.
    let mut doc = sample_document();
    set_weight(&mut doc, None);
    assert!(doc.validate().is_ok());
}

/// Los defaults de `PaintSpec::Text` son los documentados (14 px, blanco,
/// weight None) — contrato de conversión hacia `engine::Paint`.
#[test]
fn defaults_de_texto_documentados() {
    let paint = PaintSpec::Text {
        text: "x".to_string(),
        font_size: None,
        color: None,
        family: None,
        weight: None,
    };
    let engine::Paint::Text {
        font_size,
        color,
        weight,
        ..
    } = paint.to_paint()
    else {
        panic!("Text → Paint::Text");
    };
    assert_eq!(font_size, DEFAULT_FONT_SIZE);
    assert_eq!(color, DEFAULT_TEXT_COLOR);
    assert_eq!(weight, None);
}

/// Busca un nodo por clave (panics en tests si no existe).
fn find<'a>(doc: &'a Document, key: &str) -> &'a Node {
    find_optional(doc, key).unwrap_or_else(|| panic!("nodo {key:?} debe existir"))
}

/// Búsqueda DFS para tests.
fn find_optional<'a>(doc: &'a Document, key: &str) -> Option<&'a Node> {
    let mut stack: Vec<&Node> = vec![&doc.root];
    while let Some(node) = stack.pop() {
        if node.key == key {
            return Some(node);
        }
        for child in &node.children {
            stack.push(child);
        }
    }
    None
}
