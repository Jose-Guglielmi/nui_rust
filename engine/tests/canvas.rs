//! Tests de integración CPU-side de canvas (F13).
//!
//! No requieren GPU ni ventana: ejercitan el contrato público de
//! [`engine::canvas`] — [`CanvasStore`], `CanvasHandle`, `CanvasBuffer` y
//! `CanvasLine` — y la emisión de `Paint::Canvas` en la escena
//! (`engine::SceneCanvas`), incluido el traslado + clip dentro de un
//! contenedor scrolleable (F4/F10), la clasificación
//! layout-dirty/paint-dirty de `set_paint` (mismo criterio que las texturas
//! de F12) y el intercalado de rects/canvas/texturas en la secuencia de spans.
//!
//! Las líneas se entregan YA resueltas en coordenadas lógicas relativas al
//! buffer (x1, y1, x2, y2, grosor y color): el módulo es deliberadamente
//! CPU-only, igual que el almacén de texturas, y no conoce el pipeline de GPU.

use engine::canvas::{CanvasBuffer, CanvasLine, CanvasStore};
use engine::taffy::prelude::{Size, length};
use engine::taffy::{FlexDirection, Style};
use engine::{Paint, Scene, SceneSpan, TextStyle, WidgetId, WidgetTree};

/// Tolerancia de comparación de rects, en px lógicos: taffy redondea el layout
/// a la rejilla de píxeles (`round_layout`), así que las posiciones emitidas
/// pueden diferir del valor ideal en fracciones de px.
const TOL: f32 = 0.5;

/// Viewport lógica compartida por los escenarios (px lógicos).
const VIEWPORT: Size<f32> = Size {
    width: 640.0,
    height: 480.0,
};

/// Compara dos `f32` con la tolerancia [`TOL`] y un contexto legible.
fn assert_close(actual: f32, expected: f32, ctx: &str) {
    assert!(
        (actual - expected).abs() <= TOL,
        "{ctx}: se esperaba {expected} (±{TOL}) y llegó {actual}"
    );
}

/// Compara dos rects `[x, y, ancho, alto]` componente a componente.
fn assert_rect_close(actual: [f32; 4], expected: [f32; 4], ctx: &str) {
    for (index, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_close(*a, *e, &format!("{ctx}[{index}]"));
    }
}

/// Árbol de prueba: raíz columna que llena la viewport (convención del motor:
/// la raíz SIEMPRE llena la viewport, ver `normalize_root_style`).
fn column_tree() -> (WidgetTree, WidgetId) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::None,
    );
    (tree, root)
}

/// Estilo de hoja con tamaño fijo en px lógicos (sin encogerse en el flexbox).
fn fixed(width: f32, height: f32) -> Style {
    Style {
        size: Size {
            width: length(width),
            height: length(height),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// `[x, y, ancho, alto]` absolutos del layout final de un widget (px lógicos).
fn box_of(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
    let layout = tree
        .layout(id)
        .expect("layout computado tras compute_layout");
    [
        layout.location.x,
        layout.location.y,
        layout.size.width,
        layout.size.height,
    ]
}

/// Buffer de waveform 400×100 con 3 líneas distinguibles (valores literales
/// para poder comprobarlos tras mover el buffer al almacén).
fn waveform() -> CanvasBuffer {
    CanvasBuffer {
        width: 400.0,
        height: 100.0,
        lines: vec![
            CanvasLine {
                x1: 0.0,
                y1: 50.0,
                x2: 100.0,
                y2: 20.0,
                width: 1.5,
                color: [1.0, 0.0, 0.0, 1.0],
            },
            CanvasLine {
                x1: 100.0,
                y1: 20.0,
                x2: 200.0,
                y2: 80.0,
                width: 2.0,
                color: [0.0, 1.0, 0.0, 1.0],
            },
            CanvasLine {
                x1: 200.0,
                y1: 80.0,
                x2: 400.0,
                y2: 50.0,
                width: 3.0,
                color: [0.0, 0.0, 1.0, 0.5],
            },
        ],
    }
}

/// Tipos de primitiva emitidos en orden de dibujo, EXPANDIENDO los spans:
/// un tramo de `len` primitivas produce `len` entradas, de modo que los
/// tramos fusionados no ocultan el orden real de la emisión del árbol.
fn emitted_kinds(scene: &Scene) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    for span in scene.spans() {
        let (kind, len) = match span {
            SceneSpan::Rects { len, .. } => ("solid", *len),
            SceneSpan::Shadows { len, .. } => ("shadow", *len),
            SceneSpan::Texture { len, .. } => ("texture", *len),
            SceneSpan::Canvas { len, .. } => ("canvas", *len),
            SceneSpan::Text { len, .. } => ("text", *len),
            // Sin opacity no hay capas; si aparecieran, no son primitivas.
            SceneSpan::LayerBegin { .. } | SceneSpan::LayerEnd => continue,
        };
        for _ in 0..len {
            kinds.push(kind);
        }
    }
    kinds
}

/// 1. Ciclo de vida del almacén: `create` reserva un handle con buffer 0×0
///    vacío y generación 1; `set_lines` reemplaza el buffer y bumpea la
///    generación; `remove` mata el handle para siempre (get → `None`,
///    generation → 0) y un `create` posterior emite un id DISTINTO (los
///    handles son monotónicos y no reutilizables).
#[test]
fn store_lifecycle_create_setlines_remove() {
    let mut store = CanvasStore::new();

    let handle = store.create();
    assert_eq!(store.generation(handle), 1, "generación inicial = 1");
    assert_eq!(store.len(), 1);

    // Recién creado: buffer 0×0 sin líneas.
    let fresh = store
        .buffer(handle)
        .expect("el handle recién creado existe");
    assert_eq!(fresh.width, 0.0, "ancho inicial");
    assert_eq!(fresh.height, 0.0, "alto inicial");
    assert!(fresh.lines.is_empty(), "buffer inicial sin líneas");
    assert!(
        store
            .lines(handle)
            .expect("las líneas del handle recién creado existen")
            .is_empty(),
        "lines() también arranca vacío"
    );

    // set_lines reemplaza el buffer y bumpea la generación.
    store.set_lines(handle, waveform());
    assert_eq!(
        store.generation(handle),
        2,
        "set_lines bumpea la generación"
    );
    assert_eq!(store.len(), 1, "set_lines no crea canvas nuevos");

    let lines = store.lines(handle).expect("las líneas siguen existiendo");
    assert_eq!(lines.len(), 3, "tres líneas en el buffer");
    assert_eq!(lines[0].x1, 0.0, "x1 de la primera línea");
    assert_eq!(lines[0].y2, 20.0, "y2 de la primera línea");
    assert_eq!(lines[1].width, 2.0, "grosor de la segunda línea");
    assert_eq!(lines[2].color, [0.0, 0.0, 1.0, 0.5], "color de la tercera");

    let stored = store.buffer(handle).expect("el buffer sigue existiendo");
    assert_eq!(stored.width, 400.0, "ancho tras set_lines");
    assert_eq!(stored.height, 100.0, "alto tras set_lines");
    assert_eq!(stored.lines.len(), 3, "líneas reflejadas en buffer()");

    // remove mata el handle para siempre.
    let _ = store.remove(handle);
    assert!(
        store.lines(handle).is_none(),
        "lines de un handle muerto → None"
    );
    assert!(
        store.buffer(handle).is_none(),
        "buffer de un handle muerto → None"
    );
    assert_eq!(
        store.generation(handle),
        0,
        "generation de un handle muerto → 0"
    );
    assert_eq!(store.len(), 0, "el almacén queda vacío");

    // Un create posterior NO reutiliza el id eliminado.
    let second = store.create();
    assert_ne!(second, handle, "los handles no se reutilizan tras remove");
    assert_eq!(store.generation(second), 1, "el handle nuevo arranca en 1");
    assert_eq!(store.len(), 1);
}

/// 2. Contrato de `set_lines`: escribir sobre un handle eliminado es un error
///    de programación y entra en pánico (los handles obsoletos no resucitan
///    canvas, igual que los `TextureId` de F12).
#[test]
#[should_panic]
fn store_setlines_panics_on_stale_handle() {
    let mut store = CanvasStore::new();
    let handle = store.create();
    let _ = store.remove(handle);
    // El handle está muerto: set_lines debe entrar en pánico.
    store.set_lines(handle, waveform());
}

/// 3. Un widget con `Paint::Canvas { handle }` y tamaño fijo 200×100 emite
///    EXACTAMENTE un `SceneCanvas` en la escena, con el handle del paint y el
///    rect en coordenadas ABSOLUTAS de escena (las mismas del layout del
///    widget: `[x, y, ancho, alto]`, no relativas al padre).
#[test]
fn tree_canvas_widget_emits_scene_canvas() {
    let (mut tree, root) = column_tree();
    let handle = tree.canvases_mut().create();
    let widget = tree.create_widget(Some(root), fixed(200.0, 100.0), Paint::Canvas { handle });

    assert!(tree.compute_layout(root, VIEWPORT), "compute_layout corre");
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);

    let canvases = scene.canvases();
    assert_eq!(
        canvases.len(),
        1,
        "un widget con canvas emite un solo SceneCanvas"
    );
    assert_eq!(
        canvases[0].canvas, handle,
        "el handle emitido es el del paint"
    );
    assert!(
        canvases[0].clip.is_none(),
        "sin ancestros scrolleables no hay clip"
    );

    // Rect absoluto == caja del layout del widget (raíz en el origen).
    let expected = box_of(&tree, widget);
    assert_rect_close(canvases[0].rect, expected, "rect vs layout del widget");
    // Y el escenario concreto: hijo fijo 200×100 en la esquina de la viewport.
    assert_rect_close(
        canvases[0].rect,
        [0.0, 0.0, 200.0, 100.0],
        "widget fijo en el origen",
    );
}

/// 4. Cambiar SOLO el handle de `Paint::Canvas` es una mutación de paint:
///    invalida la escena (`needs_scene`) pero NO el layout (`needs_layout`
///    sigue en false) — mismo criterio que el cambio de handle de
///    `Paint::Texture` (F12). En cambio, una transición entre VARIANTES
///    (`Canvas` ↔ `Solid`) SÍ invalida el layout, porque `paint_affects_measure`
///    solo exime las transiciones del mismo measure.
#[test]
fn canvas_handle_change_is_paint_dirty_only() {
    let (mut tree, root) = column_tree();
    let first = tree.canvases_mut().create();
    let second = tree.canvases_mut().create();
    let widget = tree.create_widget(
        Some(root),
        fixed(120.0, 90.0),
        Paint::Canvas { handle: first },
    );

    let mut scene = Scene::new();
    assert!(tree.compute_layout(root, VIEWPORT));
    tree.build_scene(&mut scene);
    assert!(
        !tree.needs_layout(VIEWPORT) && !tree.needs_scene(),
        "estado estable tras layout + escena"
    );

    // Canvas(a) → Canvas(b): mismo measure ⇒ solo paint-dirty.
    tree.set_paint(widget, Paint::Canvas { handle: second });
    assert!(tree.needs_scene(), "el handle nuevo invalida la escena");
    assert!(
        !tree.needs_layout(VIEWPORT),
        "cambiar el handle NO re-computa taffy"
    );
    tree.build_scene(&mut scene);
    assert_eq!(scene.canvases().len(), 1);
    assert_eq!(
        scene.canvases()[0].canvas,
        second,
        "la escena emite el handle nuevo"
    );

    // Canvas → Solid: transición de variante ⇒ layout-dirty.
    tree.set_paint(widget, Paint::Solid { color: [1.0; 4] });
    assert!(
        tree.needs_layout(VIEWPORT),
        "Canvas→Solid invalida el layout"
    );
    assert!(tree.needs_scene(), "y también la escena");

    // Solid → Canvas: misma conclusión en el sentido contrario.
    assert!(tree.compute_layout(root, VIEWPORT));
    tree.build_scene(&mut scene);
    tree.set_paint(widget, Paint::Canvas { handle: first });
    assert!(
        tree.needs_layout(VIEWPORT),
        "Solid→Canvas invalida el layout (paint_affects_measure)"
    );
}

/// 5. Un widget con canvas dentro de un contenedor scrolleable se emite
///    TRASLADADO por `−scroll_offset` y CLIPEADO al content box del
///    contenedor (espejo del test equivalente de texturas de F12).
///    Escenario: fila scrolleable 300×200 con 5 items de 150×80 (contenido
///    750 ⇒ máximo X 450) y offset `[80, 0]`.
#[test]
fn canvas_widget_in_scrollable_translates_and_clips() {
    let (mut tree, root) = column_tree();
    let row = tree.create_widget(
        Some(root),
        Style {
            flex_direction: FlexDirection::Row,
            size: Size {
                width: length(300.0),
                height: length(200.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        },
        Paint::None,
    );

    let mut items = Vec::new();
    let mut handles = Vec::new();
    for _ in 0..5 {
        let handle = tree.canvases_mut().create();
        handles.push(handle);
        items.push(tree.create_widget(Some(row), fixed(150.0, 80.0), Paint::Canvas { handle }));
    }

    tree.set_scrollable(row, true);
    assert!(tree.compute_layout(root, VIEWPORT));
    assert_eq!(
        tree.scroll_max(row),
        [450.0, 0.0],
        "contenido 750 − viewport 300 en X, sin overflow en Y"
    );
    assert_eq!(
        tree.set_scroll_offset(row, [80.0, 0.0]),
        [80.0, 0.0],
        "el offset aplicado es el pedido"
    );

    let mut scene = Scene::new();
    tree.build_scene(&mut scene);

    let canvases = scene.canvases();
    assert_eq!(canvases.len(), 5, "un SceneCanvas por item");

    // Clip = content box del contenedor scrolleable: [0, 0, 300, 200] (sin
    // padding/border), heredado por todos los items.
    let expected_clip = [0.0, 0.0, 300.0, 200.0];

    for (index, emitted) in canvases.iter().enumerate() {
        assert_eq!(emitted.canvas, handles[index], "orden de emisión por item");
        assert_rect_close(
            emitted
                .clip
                .expect("clip heredado del contenedor scrolleable"),
            expected_clip,
            &format!("clip del item {index}"),
        );

        // Rect = caja del layout desplazada por el offset del scroll (la
        // emisión traslada el CONTENIDO, no el viewport).
        let laid_out = box_of(&tree, items[index]);
        assert_rect_close(
            emitted.rect,
            [laid_out[0] - 80.0, laid_out[1], laid_out[2], laid_out[3]],
            &format!("rect trasladado del item {index}"),
        );
    }

    // El primer item estaba en x=0 del layout: en escena queda en x=−80.
    assert_rect_close(
        canvases[0].rect,
        [-80.0, 0.0, 150.0, 80.0],
        "primer item trasladado por −80",
    );
}

/// 6. `render_systems` entrega los TRES sistemas en un solo split borrow: el
///    `TextSystem` mutable y los almacenes de texturas y canvas de solo
///    lectura. Los tres se usan en el mismo ámbito (shapear un texto vacío,
///    leer generaciones de una textura y un canvas previamente creados).
#[test]
fn render_systems_returns_three_stores() {
    let mut tree = WidgetTree::new();
    let texture = tree.textures_mut().create();
    let canvas = tree.canvases_mut().create();

    let (text_system, textures, canvases) = tree.render_systems();

    assert_eq!(
        textures.generation(texture),
        1,
        "la textura creada antes del split sigue visible"
    );
    assert_eq!(
        canvases.generation(canvas),
        1,
        "el canvas creado antes del split sigue visible"
    );

    // Uso real del &mut TextSystem: el layout vacío es 0×0 y no toca parley.
    let empty = text_system.layout_text(
        "",
        &TextStyle {
            font_size: 12.0,
            family: None,
            weight: None,
        },
        None,
    );
    assert_eq!(empty.width(), 0.0, "texto vacío mide 0 de ancho");
    assert_eq!(empty.height(), 0.0, "texto vacío mide 0 de alto");
    assert_eq!(
        text_system.shaping_count(),
        0,
        "el caso vacío no ejecuta shaping"
    );
}

/// 7. Widgets intercalados `Solid`/`Canvas`/`Texture` se emiten en el ORDEN
///    DE EMISIÓN del DFS (que es el orden de creación en el escenario): los
///    spans intercalan los tres tipos y cada lista propia conserva su orden
///    relativo. Escenario: solid, canvas, texture, solid, canvas.
#[test]
fn interleaved_solid_canvas_texture_emission_order() {
    let (mut tree, root) = column_tree();
    let canvas_a = tree.canvases_mut().create();
    let canvas_b = tree.canvases_mut().create();
    let texture = tree.textures_mut().create();

    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Solid { color: [0.5; 4] },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Canvas { handle: canvas_a },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Texture { handle: texture },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Solid { color: [0.2; 4] },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Canvas { handle: canvas_b },
    );

    assert!(tree.compute_layout(root, VIEWPORT));
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);

    // Los spans (expandiendo tramos fusionados) preservan el orden exacto de
    // creación, sin agrupar por tipo.
    assert_eq!(
        emitted_kinds(&scene),
        vec!["solid", "canvas", "texture", "solid", "canvas"],
        "orden de emisión intercalado == orden de creación"
    );

    // Cada lista propia conserva su orden relativo y sus handles.
    assert_eq!(scene.rects().len(), 2, "dos widgets Solid en la escena");
    assert_eq!(scene.canvases().len(), 2, "dos widgets Canvas en la escena");
    assert_eq!(scene.textures().len(), 1, "un widget Texture en la escena");

    assert_eq!(scene.canvases()[0].canvas, canvas_a, "primer canvas");
    assert_eq!(scene.canvases()[1].canvas, canvas_b, "segundo canvas");
    assert_eq!(scene.textures()[0].texture, texture, "handle de la textura");

    // Y caen en las filas de la columna (0, 40, 80, 120, 160).
    assert_close(scene.rects()[0].position[1], 0.0, "primer solid en y=0");
    assert_rect_close(
        scene.canvases()[0].rect,
        [0.0, 40.0, 40.0, 40.0],
        "primer canvas en y=40",
    );
    assert_rect_close(
        scene.textures()[0].rect,
        [0.0, 80.0, 40.0, 40.0],
        "textura en y=80",
    );
    assert_close(
        scene.rects()[1].position[1],
        120.0,
        "segundo solid en y=120",
    );
    assert_rect_close(
        scene.canvases()[1].rect,
        [0.0, 160.0, 40.0, 40.0],
        "segundo canvas en y=160",
    );
}
