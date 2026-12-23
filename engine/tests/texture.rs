//! Tests de integración CPU-side de texturas (F12).
//!
//! No requieren GPU ni ventana: ejercitan el contrato público de
//! [`engine::texture`] — [`TextureStore`], [`TextureId`] y `CpuTexture` — y la
//! emisión de `Paint::Texture` en la escena (`engine::SceneTexture`), incluido
//! el traslado + clip dentro de un contenedor scrolleable (F4/F10) y la
//! clasificación layout-dirty/paint-dirty de `set_paint` (criterio de Fase 4).
//!
//! Los píxeles se suben YA decodificados (RGBA8 fila por fila desde
//! arriba-izquierda): el módulo de texturas es deliberadamente CPU-only y no
//! conoce formatos de archivo. El renderer consume estos bytes para
//! `Rgba8UnormSrgb` cuando la generación cambia.

use engine::taffy::prelude::{Size, length};
use engine::taffy::{FlexDirection, Style};
use engine::{Paint, Scene, TextureId, TextureStore, WidgetId, WidgetTree};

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

/// Handles de textura emitidos en la escena, en orden de emisión.
fn scene_texture_ids(scene: &Scene) -> Vec<TextureId> {
    scene
        .textures()
        .iter()
        .map(|emitted| emitted.texture)
        .collect()
}

/// 1. Ciclo de vida del almacén: `create` reserva un handle con 1×1
///    transparente y generación 1; `upload` reemplaza píxeles y bumpea la
///    generación; `remove` mata el handle para siempre (get → `None`,
///    generation → 0) y un `create` posterior emite un id DISTINTO (los
///    handles son monotónicos y no reutilizables).
#[test]
fn store_lifecycle_create_upload_remove() {
    let mut store = TextureStore::new();
    assert!(store.is_empty(), "un almacén nuevo no tiene texturas");

    let id = store.create();
    assert_eq!(store.generation(id), 1, "generación inicial = 1");
    assert_eq!(store.len(), 1);

    // Recién creada: 1×1 completamente transparente.
    let fresh = store.get(id).expect("el handle recién creado existe");
    assert_eq!(fresh.width, 1, "ancho inicial");
    assert_eq!(fresh.height, 1, "alto inicial");
    assert_eq!(fresh.rgba, vec![0, 0, 0, 0], "píxel transparente");

    // 2×2 px RGBA8 = 16 bytes, con valores distinguibles por canal/posición.
    let pixels: Vec<u8> = (0..16u8).map(|i| i.wrapping_mul(7)).collect();
    store.upload(id, 2, 2, pixels.clone());

    assert_eq!(store.generation(id), 2, "el upload bumpea la generación");
    let uploaded = store.get(id).expect("la textura sigue existiendo");
    assert_eq!(uploaded.width, 2, "ancho tras upload");
    assert_eq!(uploaded.height, 2, "alto tras upload");
    assert_eq!(
        uploaded.rgba, pixels,
        "los píxeles subidos se conservan en orden"
    );
    assert_eq!(store.len(), 1, "upload no crea texturas nuevas");

    // remove devuelve los píxeles y deja el handle muerto para siempre.
    let removed = store.remove(id).expect("el handle existía");
    assert_eq!(removed.rgba, pixels, "remove devuelve los píxeles");
    assert!(store.get(id).is_none(), "get de un handle muerto → None");
    assert_eq!(
        store.generation(id),
        0,
        "generation de un handle muerto → 0"
    );
    assert_eq!(store.len(), 0, "el almacén queda vacío");

    // Un create posterior NO reutiliza el id eliminado.
    let second = store.create();
    assert_ne!(second, id, "los handles no se reutilizan tras remove");
    assert_eq!(store.generation(second), 1, "el handle nuevo arranca en 1");
    assert_eq!(store.len(), 1);
}

/// 2. Contrato de `upload`: `rgba.len()` debe ser exactamente
///    `width * height * 4`; cualquier otro tamaño es un error de programación
///    y entra en pánico (aquí, 3 bytes para una textura de 2×2 = 16 bytes).
#[test]
#[should_panic(expected = "no coincide con width*height*4")]
fn store_upload_panics_on_wrong_size() {
    let mut store = TextureStore::new();
    let id = store.create();
    // 2×2 px RGBA8 necesita 16 bytes; se pasan 3 a propósito.
    store.upload(id, 2, 2, vec![0, 0, 0]);
}

/// 3. Un widget con `Paint::Texture { handle }` y tamaño fijo 100×80 emite
///    EXACTAMENTE una `SceneTexture` en la escena, con el handle del paint y
///    el rect en coordenadas ABSOLUTAS de escena (las mismas del layout del
///    widget: `[x, y, ancho, alto]`, no relativas al padre).
#[test]
fn tree_texture_widget_emits_scene_texture() {
    let (mut tree, root) = column_tree();
    let handle = tree.textures_mut().create();
    let widget = tree.create_widget(Some(root), fixed(100.0, 80.0), Paint::Texture { handle });

    assert!(tree.compute_layout(root, VIEWPORT), "compute_layout corre");
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);

    let textures = scene.textures();
    assert_eq!(
        textures.len(),
        1,
        "un widget con textura emite una sola SceneTexture"
    );
    let emitted = &textures[0];
    assert_eq!(emitted.texture, handle, "el handle emitido es el del paint");

    // Rect absoluto == caja del layout del widget (raíz en el origen).
    let expected = box_of(&tree, widget);
    assert_rect_close(emitted.rect, expected, "rect vs layout del widget");
    // Y el escenario concreto: hijo fijo 100×80 en la esquina de la viewport.
    assert_rect_close(
        emitted.rect,
        [0.0, 0.0, 100.0, 80.0],
        "widget fijo en el origen",
    );
}

/// 4. Cambiar SOLO el handle de `Paint::Texture` es una mutación de paint:
///    invalida la escena (`needs_scene`) pero NO el layout (`needs_layout`
///    sigue en false) — mismo criterio que el cambio color-only de
///    `Paint::Solid`. En cambio, una transición entre VARIANTES
///    (`Solid` ↔ `Texture`) SÍ invalida el layout, porque
///    `paint_affects_measure` solo exime las transiciones del mismo measure.
#[test]
fn texture_handle_change_is_paint_dirty_only() {
    let (mut tree, root) = column_tree();
    let first = tree.textures_mut().create();
    let second = tree.textures_mut().create();
    let widget = tree.create_widget(
        Some(root),
        fixed(120.0, 90.0),
        Paint::Texture { handle: first },
    );

    let mut scene = Scene::new();
    assert!(tree.compute_layout(root, VIEWPORT));
    tree.build_scene(&mut scene);
    assert!(
        !tree.needs_layout(VIEWPORT) && !tree.needs_scene(),
        "estado estable tras layout + escena"
    );

    // Texture(a) → Texture(b): mismo measure ⇒ solo paint-dirty.
    tree.set_paint(widget, Paint::Texture { handle: second });
    assert!(tree.needs_scene(), "el handle nuevo invalida la escena");
    assert!(
        !tree.needs_layout(VIEWPORT),
        "cambiar el handle NO re-computa taffy"
    );
    tree.build_scene(&mut scene);
    assert_eq!(
        scene_texture_ids(&scene),
        vec![second],
        "la escena emite el handle nuevo"
    );

    // Texture → Solid: transición de variante ⇒ layout-dirty.
    tree.set_paint(widget, Paint::Solid { color: [1.0; 4] });
    assert!(
        tree.needs_layout(VIEWPORT),
        "Texture→Solid invalida el layout"
    );
    assert!(tree.needs_scene(), "y también la escena");

    // Solid → Texture: misma conclusión en el sentido contrario.
    assert!(tree.compute_layout(root, VIEWPORT));
    tree.build_scene(&mut scene);
    tree.set_paint(widget, Paint::Texture { handle: first });
    assert!(
        tree.needs_layout(VIEWPORT),
        "Solid→Texture invalida el layout (paint_affects_measure)"
    );
}

/// 5. Un widget con textura dentro de un contenedor scrolleable se emite
///    TRASLADADO por `−scroll_offset` y CLIPEADO al content box del
///    contenedor (espejo de los tests de rects scrolleados del workspace).
///    Escenario: fila scrolleable 300×200 con 5 items de 150×80 (contenido
///    750 ⇒ máximo X 450) y offset `[80, 0]`.
#[test]
fn texture_widget_in_scrollable_translates_and_clips() {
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
        let handle = tree.textures_mut().create();
        handles.push(handle);
        items.push(tree.create_widget(Some(row), fixed(150.0, 80.0), Paint::Texture { handle }));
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

    let textures = scene.textures();
    assert_eq!(textures.len(), 5, "una SceneTexture por item texturizado");

    // Clip = content box del contenedor scrolleable: [0, 0, 300, 200] (sin
    // padding/border), heredado por todos los items.
    let expected_clip = [0.0, 0.0, 300.0, 200.0];

    for (index, emitted) in textures.iter().enumerate() {
        assert_eq!(emitted.texture, handles[index], "orden de emisión por item");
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
        textures[0].rect,
        [-80.0, 0.0, 150.0, 80.0],
        "primer item trasladado por −80",
    );
}

/// 6. El almacén vive DENTRO del árbol y es accesible por sus accessors:
///    `textures_mut()` para mutar (create + upload) y `textures()` para leer;
///    la generación persiste entre ambas vistas.
#[test]
fn store_visible_through_tree_accessors() {
    let mut tree = WidgetTree::new();
    assert!(
        tree.textures().is_empty(),
        "el árbol arranca sin texturas registradas"
    );

    let id = tree.textures_mut().create();
    tree.textures_mut().upload(id, 1, 1, vec![10, 20, 30, 255]);

    let texture = tree
        .textures()
        .get(id)
        .expect("la textura subida vive en el almacén del árbol");
    assert_eq!(texture.width, 1);
    assert_eq!(texture.height, 1);
    assert_eq!(texture.rgba, vec![10, 20, 30, 255], "píxeles visibles");

    assert_eq!(
        tree.textures().generation(id),
        2,
        "create (1) + un upload = generación 2"
    );
    assert_eq!(tree.textures().len(), 1, "len refleja la única textura");
    assert!(!tree.textures().is_empty());
}

/// 7. Varios widgets con texturas distintas, intercalados con widgets
///    `Solid`, se emiten en el ORDEN DE EMISIÓN del DFS (que es el orden de
///    creación en el escenario): la escena mantiene las texturas en su propia
///    lista ordenada — igual que `rects()`/`text_spans()` — y los rects
///    sólidos conservan su orden relativo entre ellos.
#[test]
fn multiple_texture_widgets_emit_in_emission_order() {
    let (mut tree, root) = column_tree();
    let first = tree.textures_mut().create();
    let second = tree.textures_mut().create();
    let third = tree.textures_mut().create();

    // Orden de creación == orden de hijos (DFS): t0, solid, t1, solid, t2.
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Texture { handle: first },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Solid { color: [0.5; 4] },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Texture { handle: second },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Solid { color: [0.2; 4] },
    );
    tree.create_widget(
        Some(root),
        fixed(40.0, 40.0),
        Paint::Texture { handle: third },
    );

    assert!(tree.compute_layout(root, VIEWPORT));
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);

    // Las texturas se emiten en el orden del recorrido, no agrupadas por tipo.
    assert_eq!(
        scene_texture_ids(&scene),
        vec![first, second, third],
        "orden de emisión de las texturas == orden de creación"
    );

    // Los dos Solid intercalados también conservan su orden relativo.
    assert_eq!(scene.rects().len(), 2, "dos widgets Solid en la escena");
    assert_close(scene.rects()[0].position[1], 40.0, "primer solid en y=40");
    assert_close(
        scene.rects()[1].position[1],
        120.0,
        "segundo solid en y=120",
    );

    // Y las texturas caen en las filas de la columna (0, 80, 160).
    let textures = scene.textures();
    for (index, expected_y) in [0.0_f32, 80.0, 160.0].into_iter().enumerate() {
        assert_close(
            textures[index].rect[1],
            expected_y,
            &format!("y de la textura {index}"),
        );
        assert_rect_close(
            textures[index].rect,
            [0.0, expected_y, 40.0, 40.0],
            &format!("rect de la textura {index}"),
        );
    }
}
