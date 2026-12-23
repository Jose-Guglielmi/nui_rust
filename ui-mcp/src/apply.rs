//! Puente documento → árbol: reconstrucción completa del `WidgetTree`.
//!
//! v1 usa reconstrucción SIEMPRE (`clear()` + DFS de `create_widget`): sin
//! diff por claves, sin `set_children` que deje subárboles keep-alive
//! colgados, sin mapa persistente clave→id. El documento completo llega por
//! `load_doc` y el árbol se reemplaza entero; el motor libera los ids
//! viejos en post-orden dentro de `clear` (contrato del engine).
//!
//! La faceta [`NodeKind`](crate::doc::NodeKind) solo aporta la dirección por
//! defecto del estilo y
//! el paint esperado (ver `effective_paint`); el `WidgetTree` del motor es
//! la única fuente de verdad tras el rebuild.

use engine::{Paint, WidgetId, WidgetTree};

use crate::doc::{Document, Node, NodeKind, PaintSpec};

/// Reconstruye el árbol completo desde `doc` y devuelve la cantidad de
/// widgets creados (raíz incluida).
///
/// * `tree.clear()` primero: sin widgets huérfanos ni keep-alive colgado.
///   OJO: `clear()` también resetea foco e IME del árbol
///   (`engine/src/tree.rs:1318-1319`), así que CADA `load_doc` pierde el
///   foco vigente — degradación aceptada del applier en v1 (los
///   documentos completos se reconstruyen enteros).
/// * La raíz del documento se crea con `create_widget(None, …)`: el motor
///   normaliza su tamaño a `100%/100%`, así que SIEMPRE llena la ventana
///   sin importar el estilo pedido.
/// * `StyleSpec.scrollable == Some(true)` se aplica con
///   `WidgetTree::set_scrollable` (no es un campo de `taffy::Style`).
/// * PRECONDICIÓN: `doc.validate()` en `Ok` (el servidor valida antes de
///   enviar; claves únicas y profundidad ≤ 64 garantizan un DFS acotado).
///   El mapa `NodeKey → WidgetId` sería efímero aquí y NO se construye:
///   v1 no expone resolución de claves sobre el árbol (las mutaciones se
///   aplican sobre la copia autoritativa del servidor y viajan como
///   documentos completos).
pub fn rebuild(tree: &mut WidgetTree, doc: &Document) -> usize {
    tree.clear();
    let mut count = 0usize;
    build_subtree(tree, None, &doc.root, &mut count);
    count
}

/// DFS pre-orden: crea el nodo y engancha sus hijos debajo.
fn build_subtree(tree: &mut WidgetTree, parent: Option<WidgetId>, node: &Node, count: &mut usize) {
    let style = node.style.to_taffy(node.kind.default_axis());
    let paint = effective_paint(node);
    // El radio no vive en `Paint`: se aplica al nodo una vez creado. Solo si
    // el paint EFECTIVO es `Solid` (un `Text` con `PaintSpec::Solid` no
    // dibuja el rect y el radio no tendría efecto).
    let corner_radius = match (&node.paint, &paint) {
        (
            PaintSpec::Solid {
                corner_radius: Some(radius),
                ..
            },
            Paint::Solid { .. },
        ) => Some(*radius),
        _ => None,
    };
    let id = tree.create_widget(parent, style, paint);
    if let Some(radius) = corner_radius {
        tree.set_corner_radius(id, radius);
    }
    *count += 1;
    if node.style.scrollable == Some(true) {
        tree.set_scrollable(id, true);
    }
    for child in &node.children {
        build_subtree(tree, Some(id), child, count);
    }
}

/// Paint EFECTIVO del nodo, donde la faceta manda:
///
/// * `NodeKind::Text` SIEMPRE produce `Paint::Text` (si el `paint` del nodo
///   no era `PaintSpec::Text`, texto vacío con defaults del motor).
/// * `NodeKind::Rect` produce `Paint::Solid` solo si su `paint` es
///   `Solid`; otro paint decae a `Paint::None` (contenedor invisible).
/// * Column/Row usan el `paint` tal cual (pueden llevar fondo `Solid`).
///
/// `Texture`/`Canvas` se degradan a `Paint::None` (ver
/// [`PaintSpec::to_paint`]).
fn effective_paint(node: &Node) -> Paint {
    match node.kind {
        NodeKind::Text => match &node.paint {
            PaintSpec::Text { .. } => node.paint.to_paint(),
            _ => PaintSpec::Text {
                text: String::new(),
                font_size: None,
                color: None,
                family: None,
                weight: None,
            }
            .to_paint(),
        },
        NodeKind::Rect => match &node.paint {
            PaintSpec::Solid { .. } => node.paint.to_paint(),
            _ => Paint::None,
        },
        NodeKind::Column | NodeKind::Row => node.paint.to_paint(),
    }
}

/// viewport sintética compartida por los tests headless del crate.
#[cfg(test)]
pub(crate) fn test_viewport() -> engine::taffy::Size<f32> {
    engine::taffy::Size {
        width: 800.0,
        height: 600.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Dimension;

    /// Documento mínimo: root columna con texto y rect.
    fn sample_document() -> Document {
        let mut root = Node::container("root", NodeKind::Column);
        root.children.push(Node::text("label", "hola"));
        root.children
            .push(Node::rect("box", [0.2, 0.4, 0.8, 1.0], Some(4.0)));
        Document {
            title: None,
            background: None,
            root,
        }
    }

    #[test]
    fn rebuild_crea_todos_los_widgets_y_llena_rects() {
        let mut tree = WidgetTree::new();
        let doc = sample_document();
        let count = rebuild(&mut tree, &doc);
        assert_eq!(count, 3, "root + label + box");
        assert_eq!(tree.len(), 3);

        let root = tree.root().expect("raíz tras rebuild");
        assert_eq!(tree.children(root).len(), 2);
        // El motor normaliza la raíz: su estilo queda 100%/100%.
        let root_style = tree.style(root);
        assert_eq!(
            root_style.size.width,
            engine::taffy::style_helpers::percent(1.0),
            "la raíz SIEMPRE llena la viewport"
        );

        assert!(tree.compute_layout(root, test_viewport()));
        let label = tree.children(root)[0];
        let layout = tree.layout(label).expect("layout del texto");
        assert!(
            layout.size.width > 0.0 && layout.size.height > 0.0,
            "el texto mide su contenido"
        );
    }

    #[test]
    fn rebuild_reemplaza_el_arbol_previo_sin_fugas() {
        let mut tree = WidgetTree::new();
        let count = rebuild(&mut tree, &sample_document());
        assert_eq!(count, 3);

        let mut small = Document::default();
        small.root.children.push(Node::text("solo", "uno"));
        let count = rebuild(&mut tree, &small);
        assert_eq!(count, 2, "default root + solo");
        assert_eq!(tree.len(), 2, "clear eliminó el árbol anterior");
        assert_eq!(tree.stats().detached, 0, "sin subárboles keep-alive");
        let root = tree.root().expect("raíz nueva");
        assert_eq!(tree.children(root).len(), 1);
    }

    #[test]
    fn rebuild_aplica_facetas_de_paint() {
        let mut tree = WidgetTree::new();
        let mut doc = sample_document();
        // Text sin PaintSpec::Text: la faceta manda (Paint::Text vacío).
        doc.root.children[0].paint = PaintSpec::None;
        // Rect sin Solid: decae a invisible.
        doc.root.children[1].paint = PaintSpec::None;
        rebuild(&mut tree, &doc);

        let root = tree.root().expect("raíz");
        let label = tree.children(root)[0];
        let boxed = tree.children(root)[1];
        assert!(
            matches!(tree.paint(label), Paint::Text { .. }),
            "la faceta Text fuerza Paint::Text"
        );
        assert_eq!(
            tree.paint(boxed),
            &Paint::None,
            "Rect sin Solid → invisible"
        );

        // Column con fondo Solid usa su paint tal cual.
        doc.root.paint = PaintSpec::Solid {
            color: [0.1, 0.1, 0.2, 1.0],
            corner_radius: None,
        };
        rebuild(&mut tree, &doc);
        let root = tree.root().expect("raíz");
        assert!(matches!(tree.paint(root), Paint::Solid { .. }));
    }

    #[test]
    fn rebuild_aplica_scrollable() {
        let mut tree = WidgetTree::new();
        let mut doc = sample_document();
        let mut list = Node::container("list", NodeKind::Column);
        list.style.scrollable = Some(true);
        list.style.height = Some(Dimension::Px(100.0));
        for index in 0..10 {
            let mut item = Node::rect(format!("item{index}"), [0.5, 0.5, 0.5, 1.0], None);
            item.style.height = Some(Dimension::Px(50.0));
            // flex_shrink 0 (semántica CSS): sin él taffy ENCOGE los items
            // de alto fijo al alto del contenedor, no hay overflow y el
            // scroll_max queda en 0. Ver receta en el doc del módulo doc.
            item.style.flex_shrink = Some(0.0);
            list.children.push(item);
        }
        doc.root.children.push(list);
        rebuild(&mut tree, &doc);

        let root = tree.root().expect("raíz");
        assert!(tree.compute_layout(root, test_viewport()));
        let list_id = tree
            .children(root)
            .iter()
            .copied()
            .find(|&id| tree.scrollable(id))
            .expect("la lista llegó scrolleable");
        let max = tree.scroll_max(list_id);
        assert!(
            max[1] > 0.0,
            "10 items de 50px en 100px de alto ⇒ scroll_max.y > 0 (={:?})",
            max
        );
    }
}
