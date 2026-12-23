//! `rebuild` headless (S2/S3): reconstrucción de un
//! `engine::WidgetTree` standalone fuera de `engine::run`, layout con
//! viewport sintética 800×600 y snapshot no vacío. Mismo patrón que los
//! tests de integración de `engine` (p. ej. `engine/tests/b0_contracts.rs`):
//! `WidgetTree::new()` + `create_widget` + `compute_layout`, CPU puro sin
//! GPU ni ventana.

use serde_json::Value;
use ui_mcp::apply::rebuild;
use ui_mcp::doc::{Dimension, Document, Node, NodeKind, PaintSpec, StyleSpec};
use ui_mcp::snapshot::snapshot;

/// Viewport lógica sintética de los escenarios (px lógicos).
fn viewport() -> engine::taffy::Size<f32> {
    engine::taffy::Size {
        width: 800.0,
        height: 600.0,
    }
}

/// Documento de prueba: root columna con padding, una fila header
/// (título + rect) y una lista scrolleable con 3 rects.
fn sample_document() -> Document {
    let mut root = Node::container("root", NodeKind::Column);
    root.style.padding = Some([16.0, 16.0, 16.0, 16.0]);
    root.style.gap = Some(8.0);

    let mut header = Node::container("header", NodeKind::Row);
    header.style.height = Some(Dimension::Px(48.0));
    header.children.push(Node::text("title", "Panel MCP"));
    let mut badge = Node::rect("badge", [1.0, 0.3, 0.2, 1.0], Some(6.0));
    badge.style.width = Some(Dimension::Px(24.0));
    badge.style.height = Some(Dimension::Px(24.0));
    header.children.push(badge);
    root.children.push(header);

    let mut list = Node::container("list", NodeKind::Column);
    list.style.scrollable = Some(true);
    list.style.height = Some(Dimension::Percent(0.5));
    // 8 items × 40px = 320px > 50% de 600 (300px): el overflow deja
    // scroll_max.y > 0 para el test de scroll.
    for index in 0..8 {
        let mut item = Node::rect(format!("item-{index}"), [0.3, 0.5, 0.7, 1.0], Some(4.0));
        item.style.height = Some(Dimension::Px(40.0));
        // flex_shrink 0 (semántica CSS): sin él taffy ENCOGE los items de
        // alto fijo (8×40 = 320px en 300px) al alto disponible y el
        // scroll_max quedaría en 0. Ver receta en el doc del módulo doc.
        item.style.flex_shrink = Some(0.0);
        list.children.push(item);
    }
    root.children.push(list);

    Document {
        title: Some("ui-mcp headless".to_string()),
        background: Some([0.05, 0.05, 0.1, 1.0]),
        root,
    }
}

#[test]
fn rebuild_crea_un_widget_por_nodo_y_la_raiz_llena_la_viewport() {
    let mut tree = engine::WidgetTree::new();
    let doc = sample_document();

    // root + header + title + badge + list + 8 items = 13.
    let count = rebuild(&mut tree, &doc);
    assert_eq!(count, 13, "un widget por nodo del documento");
    assert_eq!(tree.len(), 13);

    let root = tree.root().expect("el rebuild deja raíz");
    assert_eq!(tree.children(root).len(), 2, "header + list");

    // El motor normaliza la raíz a 100%/100% SIEMPRE (tree.rs:
    // normalize_root_style), sin importar el estilo pedido en el documento.
    let root_style = tree.style(root);
    assert_eq!(
        root_style.size.width,
        engine::taffy::style_helpers::percent(1.0),
        "la raíz SIEMPRE llena la viewport"
    );

    assert!(
        tree.compute_layout(root, viewport()),
        "layout headless corre sin GPU"
    );
    let layout = tree.layout(root).expect("layout de la raíz");
    assert_eq!(layout.size.width, 800.0);
    assert_eq!(layout.size.height, 600.0);

    // Un texto mide su contenido (paint participa del measure).
    let title = find_by_path(&tree, root, &[0]);
    let title_layout = tree.layout(title).expect("layout del título");
    assert!(title_layout.size.width > 0.0, "el texto mide su shaping");
}

#[test]
fn rebuild_reemplaza_el_arbol_previo_completo() {
    let mut tree = engine::WidgetTree::new();
    let revision_after_first = {
        let count = rebuild(&mut tree, &sample_document());
        assert_eq!(count, 13, "root + header + title + badge + list + 8 items");
        tree.root()
            .map(|root| tree.compute_layout(root, viewport()))
            .expect("raíz");
        tree.revision()
    };

    let mut small = Document::default();
    small.root.children.push(Node::text("only", "uno"));
    let count = rebuild(&mut tree, &small);
    assert_eq!(count, 2, "root default + only");

    assert_eq!(tree.len(), 2, "el árbol anterior se eliminó COMPLETO");
    assert_eq!(
        tree.stats().detached,
        0,
        "rebuild jamás deja subárboles keep-alive colgados"
    );
    let root = tree.root().expect("raíz nueva");
    assert_eq!(tree.children(root).len(), 1);
    assert!(
        tree.revision() > revision_after_first,
        "reconstruir sube la revisión del árbol"
    );

    // Segundo rebuild consecutivo sobre documento default: también limpio.
    let count = rebuild(&mut tree, &Document::default());
    assert_eq!(count, 1, "solo la raíz");
    assert_eq!(tree.len(), 1);
}

#[test]
fn scrollable_del_documento_llega_al_arbol_con_overflow() {
    let mut tree = engine::WidgetTree::new();
    rebuild(&mut tree, &sample_document());
    let root = tree.root().expect("raíz");
    tree.compute_layout(root, viewport());

    // "list" es el segundo hijo de la raíz.
    let list = tree.children(root)[1];
    assert!(tree.scrollable(list), "set_scrollable aplicado");
    // Scrollable implica Overflow::Scroll (contrato del engine) y el
    // contenido (8×40 = 320px) excede el 50% de 600 (300px) ⇒ max.y > 0.
    let max = tree.scroll_max(list);
    assert!(max[1] > 0.0, "scroll_max.y = {:?}", max);
    // El offset sigue en 0 (nadie scrolleó).
    assert_eq!(tree.scroll_offset(list), [0.0, 0.0]);
}

/// El snapshot tras rebuild+layout describe el árbol REAL: ordinales DFS,
/// rects del layout, la escena con rects y el estado de scroll.
#[test]
fn snapshot_tras_rebuild_es_no_vacio_y_con_rects() {
    let mut tree = engine::WidgetTree::new();
    rebuild(&mut tree, &sample_document());
    let root = tree.root().expect("raíz");
    tree.compute_layout(root, viewport());

    let snap = snapshot(&mut tree);
    assert_eq!(
        snap.get("revision").and_then(Value::as_u64),
        Some(tree.revision()),
        "la revisión del árbol viaja en el snapshot"
    );

    // --- tree: 13 nodos en DFS pre-orden (root→header→title→badge→list→8 items). ---
    let nodes = snap
        .get("tree")
        .and_then(Value::as_array)
        .expect("tree es un array");
    assert_eq!(nodes.len(), 13);
    let first = &nodes[0];
    assert_eq!(first.get("ordinal").and_then(Value::as_u64), Some(0));
    assert!(
        first.get("parent").expect("parent").is_null(),
        "raíz sin padre"
    );
    let root_rect = first.get("rect").expect("rect");
    assert_eq!(root_rect.get(0).and_then(Value::as_f64), Some(0.0));
    assert_eq!(root_rect.get(1).and_then(Value::as_f64), Some(0.0));
    assert_eq!(root_rect.get(2).and_then(Value::as_f64), Some(800.0));
    assert_eq!(root_rect.get(3).and_then(Value::as_f64), Some(600.0));

    // Orden DFS: ordinal 1 es el primer hijo (header), su parent es 0.
    let header = &nodes[1];
    assert_eq!(header.get("parent").and_then(Value::as_u64), Some(0));
    // La lista (ordinal 4: root→header→title→badge→list) es scrolleable.
    let list = &nodes[4];
    let scroll = list.get("scroll").expect("scroll");
    assert!(!scroll.is_null(), "la lista reporta estado de scroll");
    let max_y = scroll
        .get("max")
        .and_then(Value::as_array)
        .and_then(|max| max.get(1))
        .and_then(Value::as_f64);
    assert!(matches!(max_y, Some(y) if y > 0.0), "max.y = {max_y:?}");

    // --- scene: el badge (24×24, radius 6) emite su rect. ---
    let scene = snap.get("scene").expect("scene");
    let rects = scene
        .get("rects")
        .and_then(Value::as_array)
        .expect("rects array");
    assert!(!rects.is_empty(), "los rects sólidos se emiten a la escena");
    let badge = rects
        .iter()
        .find(|rect| {
            rect.get("size").and_then(Value::as_array)
                == Some(&vec![serde_json::json!(24.0), serde_json::json!(24.0)])
        })
        .expect("el rect del badge 24×24");
    assert_eq!(
        badge.get("corner_radius").and_then(Value::as_f64),
        Some(6.0)
    );

    // --- scene: el título emite un span de texto sin clip (sin scroll en
    // su cadena de ancestros). ---
    let texts = scene
        .get("text_spans")
        .and_then(Value::as_array)
        .expect("text_spans array");
    assert_eq!(texts.len(), 1, "un span de texto (el título)");
    let span = &texts[0];
    let glyphs = span.get("glyphs").and_then(Value::as_u64);
    assert!(
        matches!(glyphs, Some(n) if n > 0),
        "el título shapea al menos un glifo (={glyphs:?})"
    );
    assert!(
        span.get("clip").expect("clip").is_null(),
        "sin contenedor scrolleable en la cadena ⇒ clip null"
    );
}

/// Un documento solo-texto produce SOLO spans de texto en la escena (sin
/// rects), y el snapshot lo refleja.
#[test]
fn snapshot_de_documento_solo_texto_no_tiene_rects() {
    let mut root = Node::container("root", NodeKind::Column);
    root.children.push(Node::text("label", "solo texto"));
    let doc = Document {
        title: None,
        background: None,
        root,
    };
    let mut tree = engine::WidgetTree::new();
    rebuild(&mut tree, &doc);
    let tree_root = tree.root().expect("raíz");
    tree.compute_layout(tree_root, viewport());

    let snap = snapshot(&mut tree);
    let scene = snap.get("scene").expect("scene");
    let rects = scene.get("rects").and_then(Value::as_array).expect("rects");
    assert!(rects.is_empty(), "Paint::None no emite rects");
    let texts = scene
        .get("text_spans")
        .and_then(Value::as_array)
        .expect("text_spans");
    assert_eq!(texts.len(), 1);
}

/// Busca un widget por ruta de índices de `children` desde un ancestro
/// (panics en tests si la ruta no existe).
fn find_by_path(
    tree: &engine::WidgetTree,
    start: engine::WidgetId,
    path: &[usize],
) -> engine::WidgetId {
    let mut current = start;
    for &index in path {
        let children = tree.children(current);
        current = children
            .get(index)
            .copied()
            .unwrap_or_else(|| panic!("ruta {path:?} inválida desde el ancestro"));
    }
    current
}

/// `PaintSpec::None` y variantes degradadas (`Texture`/`Canvas`) llegan al
/// árbol como contenedores invisibles (v1 sin subida real).
#[test]
fn texture_y_canvas_se_degradan_a_paint_none() {
    let mut root = Node::container("root", NodeKind::Column);
    root.children.push(Node {
        key: "img".to_string(),
        kind: NodeKind::Rect,
        style: StyleSpec {
            width: Some(Dimension::Px(64.0)),
            height: Some(Dimension::Px(64.0)),
            ..StyleSpec::default()
        },
        paint: PaintSpec::Texture,
        children: Vec::new(),
    });
    let doc = Document {
        title: None,
        background: None,
        root,
    };
    let mut tree = engine::WidgetTree::new();
    let count = rebuild(&mut tree, &doc);
    assert_eq!(count, 2);
    let root = tree.root().expect("raíz");
    let img = tree.children(root)[0];
    assert_eq!(
        tree.paint(img),
        &engine::Paint::None,
        "Texture se degrada a Paint::None en v1 (TODO ui-mcp v2)"
    );
}
