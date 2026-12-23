//! Instantánea JSON del árbol y de la escena para inspección remota.
//!
//! El `WidgetTree` NO conserva las claves del documento (son lógicas del
//! protocolo), así que el snapshot identifica nodos por **ordinal** de DFS
//! pre-orden desde la raíz. Cada nodo reporta su rect del layout
//! (`WidgetTree::layout`), un resumen del paint/estilo y su estado de
//! scroll. La parte de escena se construye con `WidgetTree::build_scene`
//! sobre una `Scene` efímera y lista rects y tramos de texto con el clip
//! que portan los `SceneSpan` (px lógicos; `null` = sin clip).
//!
//! Todo se arma con `serde_json::json!`: la salida es serializable sin
//! tipos intermedios propios.

use engine::scene::{Scene, SceneSpan};
use engine::taffy::{
    Dimension, ExpandedDimension, ExpandedLengthPercentage, ExpandedLengthPercentageAuto,
    FlexDirection, LengthPercentage, LengthPercentageAuto,
};
use engine::{Paint, WidgetId, WidgetTree};
use serde_json::{Value, json};

/// Construye el snapshot completo del árbol:
///
/// ```json
/// {
///   "revision": 12,
///   "tree":  [ {ordinal, parent, paint, style, rect, scroll}, … ],
///   "scene": { "revision": 12, "rects": […], "text_spans": […] }
/// }
/// ```
///
/// OJO con los DOS `revision` (NO son el mismo contador):
///
/// * El `revision` de ARRIBA (nivel mensaje) es
///   `WidgetTree::revision`: contador de MUTACIONES del árbol (sube con
///   cada `rebuild`/mutación estructural). Es el que correlaciona el
///   estado del árbol entre servidor y visor.
/// * El `revision` de DENTRO de `scene` es `Scene::revision` (motor):
///   contador de BUILDS de escena (sube cada vez que `build_scene`
///   reconstruye la escena, incl. frames sin cambios de árbol). Un cliente
///   IA NO debe compararlos entre sí ni usar el de `scene` para decidir si
///   el árbol cambió: para eso está el del mensaje.
///
/// Requiere `&mut tree` porque `build_scene` registra el estado de los
/// contadores de suciedad. Llamar DESPUÉS de `compute_layout`: los widgets
/// sin layout salen con `rect: null` y no aportan primitivas a la escena.
#[must_use]
pub fn snapshot(tree: &mut WidgetTree) -> Value {
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);
    let tree_json = tree_snapshot(tree);
    let scene_json = scene_snapshot(&scene);
    json!({
        "revision": tree.revision(),
        "tree": tree_json,
        "scene": scene_json,
    })
}

/// Árbol como lista de nodos en DFS pre-orden (el `ordinal` es la posición
/// en esa lista; `parent` es el ordinal del padre, `null` en la raíz).
fn tree_snapshot(tree: &WidgetTree) -> Value {
    let mut nodes: Vec<Value> = Vec::new();
    let Some(root) = tree.root() else {
        return json!([]);
    };
    // Pila de (id, ordinal del padre). Los hijos se apilan en reversa para
    // preservar el orden DFS pre-orden de `children`; el ordinal de cada
    // nodo es su posición en `nodes`.
    let mut stack: Vec<(WidgetId, Option<usize>)> = vec![(root, None)];
    while let Some((id, parent)) = stack.pop() {
        let ordinal = nodes.len();
        for child in tree.children(id).iter().rev() {
            stack.push((*child, Some(ordinal)));
        }
        nodes.push(node_json(tree, id, ordinal, parent));
    }
    json!(nodes)
}

/// Resumen JSON de UN widget del árbol.
fn node_json(tree: &WidgetTree, id: WidgetId, ordinal: usize, parent: Option<usize>) -> Value {
    let rect = tree.layout(id).map(|layout| {
        json!([
            layout.location.x,
            layout.location.y,
            layout.size.width,
            layout.size.height,
        ])
    });
    let scroll = if tree.scrollable(id) {
        json!({
            "offset": tree.scroll_offset(id),
            "max": tree.scroll_max(id),
        })
    } else {
        Value::Null
    };
    json!({
        "ordinal": ordinal,
        "parent": parent,
        "paint": paint_summary(tree.paint(id), tree.corner_radius(id)),
        "style": style_summary(tree.style(id)),
        "rect": rect,
        "scroll": scroll,
    })
}

/// Resumen del paint del widget (`kind_paint_resumido` del contrato).
fn paint_summary(paint: &Paint, corner_radius: Option<f32>) -> Value {
    match paint {
        Paint::None => json!({ "type": "none" }),
        Paint::Solid { color } => json!({
            "type": "solid",
            "color": color,
            "corner_radius": corner_radius.unwrap_or(0.0),
        }),
        Paint::LinearGradient { from, to, vertical } => json!({
            "type": "linear_gradient",
            "from": from,
            "to": to,
            "vertical": vertical,
            "corner_radius": corner_radius.unwrap_or(0.0),
        }),
        Paint::Text {
            content,
            font_size,
            color,
            family,
            weight,
        } => {
            // Resumen: preview acotado + longitud, no el texto completo
            // (un documento con párrafos largos no debe inflar el snapshot).
            let preview: String = content.chars().take(80).collect();
            json!({
                "type": "text",
                "chars": content.chars().count(),
                "preview": preview,
                "font_size": font_size,
                "color": color,
                "family": family,
                "weight": weight,
            })
        }
        // No llegan por `rebuild` en v1 (se degradan a None), pero el árbol
        // podría contenerlos si otro camino los creó: se reportan igual.
        Paint::Texture { .. } => json!({ "type": "texture" }),
        Paint::Canvas { .. } => json!({ "type": "canvas" }),
    }
}

/// Resumen del estilo flexbox del widget (`style_resumido` del contrato).
fn style_summary(style: &engine::taffy::Style) -> Value {
    let direction = match style.flex_direction {
        FlexDirection::Column | FlexDirection::ColumnReverse => "column",
        FlexDirection::Row | FlexDirection::RowReverse => "row",
    };
    json!({
        "direction": direction,
        "grow": style.flex_grow,
        "shrink": style.flex_shrink,
        "width": dimension_str(style.size.width),
        "height": dimension_str(style.size.height),
        "gap": [length_percent_str(style.gap.width), length_percent_str(style.gap.height)],
        "padding": [
            length_percent_str(style.padding.left),
            length_percent_str(style.padding.top),
            length_percent_str(style.padding.right),
            length_percent_str(style.padding.bottom),
        ],
        "margin": [
            length_percent_auto_str(style.margin.left),
            length_percent_auto_str(style.margin.top),
            length_percent_auto_str(style.margin.right),
            length_percent_auto_str(style.margin.bottom),
        ],
    })
}

/// `taffy::Dimension` legible: `"auto"`, `"120px"` o `"50%"`.
///
/// En taffy 0.15.1 los tipos de dimensión son STRUCTS compactos sobre
/// `CompactLength` (dimension.rs:329) SIN variantes matcheables: la vía
/// oficial de inspección es `expand()`
/// (taffy-0.15.1/src/style/dimension.rs:554-577, documentado "useful ...
/// for style inspection or serialization"), que devuelve el enum público
/// [`ExpandedDimension`]. Match exhaustivo: la feature `calc` de taffy está
/// OFF en este workspace (engine/Cargo.toml pide solo
/// std/flexbox/block_layout/content_size y ningún otro miembro depende de
/// taffy), así que `FitContentCalc`/`Calc` no existen en esta build.
fn dimension_str(dimension: Dimension) -> String {
    match dimension.expand() {
        ExpandedDimension::Length(px) => format!("{px}px"),
        ExpandedDimension::Percent(fraction) => format!("{}%", fraction * 100.0),
        ExpandedDimension::Auto => "auto".to_string(),
        ExpandedDimension::MinContent => "min-content".to_string(),
        ExpandedDimension::MaxContent => "max-content".to_string(),
        ExpandedDimension::FitContentPx(limit) => format!("fit-content({limit}px)"),
        ExpandedDimension::FitContentPercent(fraction) => {
            format!("fit-content({}%)", fraction * 100.0)
        }
        ExpandedDimension::FitContent => "fit-content".to_string(),
        ExpandedDimension::Stretch => "stretch".to_string(),
        ExpandedDimension::Content => "content".to_string(),
    }
}

/// `taffy::LengthPercentage` legible: `"8px"` o `"50%"` (vía `expand()`,
/// ver [`dimension_str`]).
fn length_percent_str(value: LengthPercentage) -> String {
    match value.expand() {
        ExpandedLengthPercentage::Length(px) => format!("{px}px"),
        ExpandedLengthPercentage::Percent(fraction) => format!("{}%", fraction * 100.0),
    }
}

/// `taffy::LengthPercentageAuto` legible: `"auto"`, `"4px"` o `"25%"` (vía
/// `expand()`, ver [`dimension_str`]).
fn length_percent_auto_str(value: LengthPercentageAuto) -> String {
    match value.expand() {
        ExpandedLengthPercentageAuto::Auto => "auto".to_string(),
        ExpandedLengthPercentageAuto::Length(px) => format!("{px}px"),
        ExpandedLengthPercentageAuto::Percent(fraction) => format!("{}%", fraction * 100.0),
    }
}

/// Escena como JSON: rects y tramos de texto con el clip de su span.
///
/// El clip NO vive en `Rect`/`SceneTextSpan` sino en los `SceneSpan` (tramos
/// contiguos del mismo tipo): se recorren en orden de dibujo y se propagan a
/// cada primitiva que cubren. Todos los accesores necesarios
/// (`Scene::rects`, `Scene::text_spans`, `Scene::spans`, `Scene::revision`)
/// son públicos en `engine::scene`; no hay nada que degradar.
fn scene_snapshot(scene: &Scene) -> Value {
    let rects = scene.rects();
    let texts = scene.text_spans();
    let mut rect_clips: Vec<Option<[f32; 4]>> = vec![None; rects.len()];
    let mut text_clips: Vec<Option<[f32; 4]>> = vec![None; texts.len()];

    // Cursor de instancias de glifo: los tramos Text indexan instancias
    // aplanadas (glifos de todos los runs), no spans de texto.
    let mut glyph_cursor: u32 = 0;
    let mut text_index: usize = 0;
    for span in scene.spans() {
        match *span {
            SceneSpan::Rects { start, len, clip } => {
                // Tramo de rects contiguos: el clip cubre exactamente ese
                // rango (skip/take acotan defensivamente el índice).
                for slot in rect_clips
                    .iter_mut()
                    .skip(start as usize)
                    .take(len as usize)
                {
                    *slot = clip;
                }
            }
            SceneSpan::Text { start, len, clip } => {
                let tramo = start..(start + len);
                while text_index < texts.len() {
                    let span_len = texts[text_index].glyphs.len() as u32;
                    let span_range = glyph_cursor..(glyph_cursor + span_len);
                    if span_range.end <= tramo.start {
                        // Span de texto completamente antes del tramo.
                        glyph_cursor = span_range.end;
                        text_index += 1;
                        continue;
                    }
                    if span_range.start >= tramo.end {
                        break;
                    }
                    // El span intersecta el tramo: primer clip gana.
                    if text_clips[text_index].is_none() {
                        text_clips[text_index] = clip;
                    }
                    if span_range.end <= tramo.end {
                        glyph_cursor = span_range.end;
                        text_index += 1;
                    } else {
                        // El span sigue más allá del tramo: v1 deja el
                        // primer clip; el resto del span lo cubrirá otro
                        // tramo (raro: un run repartido en dos clips).
                        break;
                    }
                }
            }
            // v1 sin texturas, canvases ni sombras en documentos ui-mcp.
            SceneSpan::Shadows { .. } | SceneSpan::Texture { .. } | SceneSpan::Canvas { .. } => {}
            // Las capas de opacidad no cambian el snapshot de primitivas; el
            // clip de sus hijos se sigue leyendo de sus propios spans.
            SceneSpan::LayerBegin { .. } | SceneSpan::LayerEnd => {}
        }
    }

    let rects_json: Vec<Value> = rects
        .iter()
        .zip(rect_clips)
        .map(|(rect, clip)| {
            json!({
                "pos": rect.position,
                "size": rect.size,
                "corner_radius": rect.corner_radius,
                "color": rect.color,
                "clip": clip,
            })
        })
        .collect();
    let texts_json: Vec<Value> = texts
        .iter()
        .zip(text_clips)
        .map(|(span, clip)| {
            json!({
                "origin": span.origin,
                "font_size": span.font_size,
                "color": span.color,
                "glyphs": span.glyphs.len(),
                "clip": clip,
            })
        })
        .collect();
    json!({
        "revision": scene.revision(),
        "rects": rects_json,
        "text_spans": texts_json,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::rebuild;
    use crate::doc::{Document, Node, NodeKind, StyleSpec};

    /// viewport sintética de los tests (800×600).
    fn viewport() -> engine::taffy::Size<f32> {
        engine::taffy::Size {
            width: 800.0,
            height: 600.0,
        }
    }

    /// root columna con rect 100×50 y texto.
    fn sample_tree() -> (WidgetTree, Document) {
        let mut root = Node::container("root", NodeKind::Column);
        let mut boxed = Node::rect("box", [0.2, 0.4, 0.8, 1.0], Some(4.0));
        boxed.style.width = Some(crate::doc::Dimension::Px(100.0));
        boxed.style.height = Some(crate::doc::Dimension::Px(50.0));
        root.children.push(boxed);
        root.children.push(Node::text("label", "snapshot"));
        let doc = Document {
            title: None,
            background: None,
            root,
        };
        let mut tree = WidgetTree::new();
        rebuild(&mut tree, &doc);
        let tree_root = tree.root().expect("raíz");
        assert!(tree.compute_layout(tree_root, viewport()));
        (tree, doc)
    }

    #[test]
    fn snapshot_incluye_arbol_escena_y_revision() {
        let (mut tree, _) = sample_tree();
        let revision = tree.revision();
        let snap = snapshot(&mut tree);

        assert_eq!(
            snap.get("revision").and_then(Value::as_u64),
            Some(revision),
            "revision del árbol en el tope"
        );

        let nodes = snap
            .get("tree")
            .and_then(Value::as_array)
            .expect("tree es array");
        assert_eq!(nodes.len(), 3, "root + box + label");
        let first = &nodes[0];
        assert_eq!(first.get("ordinal").and_then(Value::as_u64), Some(0));
        assert!(
            first.get("parent").expect("parent").is_null(),
            "la raíz no tiene padre"
        );
        let rect = first.get("rect").expect("rect");
        assert_eq!(
            rect.get(2).and_then(Value::as_f64),
            Some(800.0),
            "la raíz llena la viewport (ancho 800)"
        );

        let scene = snap.get("scene").expect("scene");
        let rects = scene
            .get("rects")
            .and_then(Value::as_array)
            .expect("rects array");
        assert!(!rects.is_empty(), "el rect del documento debe emitirse");
        let first_rect = &rects[0];
        assert_eq!(
            first_rect.get("size").and_then(Value::as_array),
            Some(&vec![json!(100.0), json!(50.0)]),
            "rect 100×50 del documento"
        );
        let texts = scene
            .get("text_spans")
            .and_then(Value::as_array)
            .expect("text_spans array");
        assert_eq!(texts.len(), 1, "un span de texto");
    }

    #[test]
    fn snapshot_de_arbol_vacio_es_valido() {
        let mut tree = WidgetTree::new();
        let snap = snapshot(&mut tree);
        assert_eq!(
            snap.get("tree").and_then(Value::as_array).map(Vec::len),
            Some(0)
        );
        assert!(snap.get("scene").is_some());
    }

    #[test]
    fn snapshot_reporta_scroll_cuando_aplica() {
        let mut root = Node::container("root", NodeKind::Column);
        let mut list = Node::container("list", NodeKind::Column);
        list.style = StyleSpec {
            scrollable: Some(true),
            height: Some(crate::doc::Dimension::Px(100.0)),
            ..StyleSpec::default()
        };
        for index in 0..5 {
            let mut item = Node::rect(format!("item{index}"), [0.5, 0.5, 0.5, 1.0], None);
            item.style.height = Some(crate::doc::Dimension::Px(50.0));
            // flex_shrink 0 (semántica CSS): sin él taffy ENCOGE los items
            // de alto fijo al alto del contenedor y no hay overflow (T1).
            item.style.flex_shrink = Some(0.0);
            list.children.push(item);
        }
        root.children.push(list);
        let doc = Document {
            title: None,
            background: None,
            root,
        };
        let mut tree = WidgetTree::new();
        rebuild(&mut tree, &doc);
        let tree_root = tree.root().expect("raíz");
        assert!(tree.compute_layout(tree_root, viewport()));

        let snap = snapshot(&mut tree);
        let nodes = snap.get("tree").and_then(Value::as_array).expect("array");
        let scrollables: Vec<&Value> = nodes
            .iter()
            .filter(|node| !node.get("scroll").expect("scroll").is_null())
            .collect();
        assert_eq!(scrollables.len(), 1, "solo la lista es scrolleable");
        let max_y = scrollables[0]
            .get("scroll")
            .and_then(|scroll| scroll.get("max"))
            .and_then(|max| max.get(1))
            .and_then(Value::as_f64);
        assert!(
            matches!(max_y, Some(y) if y > 0.0),
            "5 items de 50px en 100px ⇒ max.y > 0 (={max_y:?})"
        );
    }
}
