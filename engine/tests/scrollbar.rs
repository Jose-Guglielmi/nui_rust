//! Tests de integración CPU-side del `ScrollBar` (Fase 10b).
//!
//! No requieren GPU ni ventana: construyen un `WidgetTree` real, computan
//! layout con taffy y ejercitan el contrato del componente
//! `engine::scrollbar::ScrollBar`:
//!
//! * `attach` crea track + thumb, engancha el drag del thumb y el hook
//!   `on_scroll` del target, y hace el sync inicial.
//! * `sync` relee el layout (max por eje) y actualiza visibilidad, largo y
//!   posición del thumb.
//! * El drag del thumb mueve el offset del target de forma proporcional al
//!   recorrido disponible (`track_len - thumb_len`).
//! * Si la app elimina target/track/thumb, `sync`, drag y hover pasan a
//!   no-op; un gesto en curso se finaliza sin leer geometría del target
//!   muerto.
//!
//! La geometría compartida es: viewport 600×400, `viewport_box` 400×200
//! (`Position::Relative`, contiene al target y es el parent del bar), target
//! scrolleable de 400×200 con 6 hijos de 150×100. En horizontal el overflow
//! es 900−400 = 500 en X; en vertical es 600−200 = 400 en Y.

use std::cell::Cell;
use std::rc::Rc;

use engine::scrollbar::{Orientation, ScrollBar, ScrollBarOpts, ScrollBarVisibility};
use engine::taffy::prelude::{FlexDirection, Position, Size, length};
use engine::taffy::{Dimension, Display, ExpandedDimension, Style};
use engine::{DragInfo, DragPhase, Paint, WidgetId, WidgetTree};

/// Viewport compartida por todos los escenarios (px lógicos).
const VIEWPORT: Size<f32> = Size {
    width: 600.0,
    height: 400.0,
};

/// Escenario completo: árbol + ids del target, del bar y de sus dos widgets.
struct Scenario {
    tree: WidgetTree,
    root: WidgetId,
    target: WidgetId,
    bar: ScrollBar,
    track: WidgetId,
    thumb: WidgetId,
}

/// Estilo de un hijo del target: 150×100 sin shrink (si encogiera no habría
/// overflow y el test de scrollbar no tendría nada que medir).
fn item_style() -> Style {
    Style {
        size: Size {
            width: length(150.0),
            height: length(100.0),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Añade un hijo más al target (usado por el test de crecimiento).
fn add_item(tree: &mut WidgetTree, target: WidgetId) {
    tree.create_widget(
        Some(target),
        item_style(),
        Paint::Solid {
            color: [0.4, 0.5, 0.6, 1.0],
        },
    );
}

/// Construye el escenario base y deja layout + sync inicial ya aplicados.
///
/// Orden deliberado: primero se computa el layout REAL (para que `attach` vea
/// el `scroll_max` correcto en su sync inicial) y después se vuelve a computar
/// para que el `set_style` del thumb emitido por el sync se refleje en
/// `tree.layout(thumb)`.
fn build_scenario(orientation: Orientation, children: usize) -> Scenario {
    let mut tree = WidgetTree::new();

    // Raíz columna: la viewport_box queda arriba-izquierda.
    let root = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::None,
    );

    // Contenedor RELATIVE: es el parent del bar (los widgets del scrollbar son
    // absolutos) y contiene al target scrolleable.
    let viewport_box = tree.create_widget(
        Some(root),
        Style {
            position: Position::Relative,
            size: Size {
                width: length(400.0),
                height: length(200.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        },
        Paint::None,
    );

    let direction = match &orientation {
        Orientation::Horizontal => FlexDirection::Row,
        Orientation::Vertical => FlexDirection::Column,
    };
    let target = tree.create_widget(
        Some(viewport_box),
        Style {
            flex_direction: direction,
            size: Size {
                width: length(400.0),
                height: length(200.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        },
        Paint::None,
    );

    for _ in 0..children {
        add_item(&mut tree, target);
    }

    // SIEMPRE set_scrollable(true): activa `Overflow::Scroll` y hace que
    // taffy compute el overflow del contenido (origen de `scroll_max`).
    tree.set_scrollable(target, true);
    tree.compute_layout(root, VIEWPORT);

    let bar = ScrollBar::attach(
        &mut tree,
        viewport_box,
        target,
        orientation,
        ScrollBarOpts::default(),
    );
    let (track, thumb) = bar.widgets();

    // El sync inicial cambió estilos del thumb; hace falta re-layout para
    // observarlo en `tree.layout`.
    tree.compute_layout(root, VIEWPORT);

    // El sync de `attach` es provisional por diseño (el track recién creado
    // aún no tiene layout → track_len = 0 → thumb de largo 0). Tras el
    // re-layout hay que sincronizar de nuevo y reflejar el `set_style` del
    // thumb en el layout, tal como dicta el contrato de `attach`.
    bar.sync(&mut tree);
    tree.compute_layout(root, VIEWPORT);

    Scenario {
        tree,
        root,
        target,
        bar,
        track,
        thumb,
    }
}

/// Layout de un widget (debe existir tras `compute_layout`).
fn layout_of(tree: &WidgetTree, id: WidgetId) -> &engine::taffy::Layout {
    tree.layout(id)
        .expect("todo widget del escenario debe tener layout tras compute_layout")
}

/// Posición ABSOLUTA (acumulando `location` de todos los ancestros). El
/// layout no aplica scroll: solo suma la jerarquía.
fn abs_location(tree: &WidgetTree, id: WidgetId) -> [f32; 2] {
    let mut position = [0.0, 0.0];
    let mut current = Some(id);
    while let Some(widget) = current {
        let layout = layout_of(tree, widget);
        position[0] += layout.location.x;
        position[1] += layout.location.y;
        current = tree.parent(widget);
    }
    position
}

/// Posición del thumb relativa al track (independiente de si el thumb cuelga
/// directamente del track o de un contenedor intermedio).
fn thumb_track_offset(tree: &WidgetTree, track: WidgetId, thumb: WidgetId) -> [f32; 2] {
    let thumb_position = abs_location(tree, thumb);
    let track_position = abs_location(tree, track);
    [
        thumb_position[0] - track_position[0],
        thumb_position[1] - track_position[1],
    ]
}

/// `DragInfo` sintética. `delta` y `total` se pasan explícitos para cubrir
/// implementaciones que integren deltas y las que lean el acumulado.
fn drag_info(phase: DragPhase, delta: [f32; 2], total: [f32; 2]) -> DragInfo {
    DragInfo {
        phase,
        position: [0.0, 0.0],
        delta,
        total,
        modifiers: Default::default(),
    }
}

/// 1. `attach` engancha track + thumb y hace el sync inicial: con overflow en
///    X el track y el thumb son visibles (`Display::Flex`) y el thumb mide lo
///    que dicta la fórmula cuadrática `track² / (track + max)`, sin superar el
///    track. Control: sin overflow (2 hijos que caben) el track se oculta con
///    `Display::None`.
#[test]
fn attach_wires_and_initial_sync_hides_or_shows() {
    let scenario = build_scenario(Orientation::Horizontal, 6);

    let max = scenario.tree.scroll_max(scenario.target);
    assert!(
        (max[0] - 500.0).abs() <= 0.5,
        "6 hijos de 150 en un target de 400 deben dar overflow X 500, fue {max:?}"
    );
    assert!(
        max[1].abs() <= 0.5,
        "los hijos miden 100 de alto en un target de 200: sin overflow Y, fue {max:?}"
    );

    assert_eq!(
        scenario.tree.style(scenario.track).display,
        Display::Flex,
        "con overflow el track debe ser visible"
    );
    assert_eq!(
        scenario.tree.style(scenario.thumb).display,
        Display::Flex,
        "con overflow el thumb debe ser visible"
    );

    let track_len = layout_of(&scenario.tree, scenario.track).size.width;
    let thumb_len = layout_of(&scenario.tree, scenario.thumb).size.width;
    let expected = track_len * track_len / (track_len + max[0]);
    assert!(
        (thumb_len - expected).abs() <= 2.0,
        "thumb {thumb_len} px vs fórmula {expected} px (track {track_len}, max {})",
        max[0]
    );
    assert!(
        thumb_len > 0.0 && thumb_len < track_len,
        "el thumb debe quedar dentro del track: {thumb_len} de {track_len}"
    );

    // Control sin overflow: 2 hijos de 150 caben en 400 → track oculto.
    let flat = build_scenario(Orientation::Horizontal, 2);
    assert_eq!(
        flat.tree.scroll_max(flat.target),
        [0.0, 0.0],
        "2 hijos de 150 no generan scroll en un target de 400"
    );
    assert_eq!(
        flat.tree.style(flat.track).display,
        Display::None,
        "sin overflow el track debe ocultarse"
    );
}

/// 2. Un cambio de offset estilo rueda (`set_scroll_offset`, el punto único
///    que dispara `on_scroll`) mueve el thumb sin polling: a mitad de offset
///    el thumb queda a mitad del recorrido, y al volver a 0 regresa al inicio.
#[test]
fn wheel_style_offset_change_moves_thumb_via_on_scroll() {
    let mut scenario = build_scenario(Orientation::Horizontal, 6);
    let max = scenario.tree.scroll_max(scenario.target)[0];
    assert!(
        max > 0.0,
        "el escenario debe tener overflow para mover el thumb"
    );

    let start = thumb_track_offset(&scenario.tree, scenario.track, scenario.thumb);

    // Offset máximo: el hook on_scroll del target hace sync y el thumb se va
    // al final del recorrido. El set_style del thumb exige re-layout.
    scenario.tree.set_scroll_offset(scenario.target, [max, 0.0]);
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let end = thumb_track_offset(&scenario.tree, scenario.track, scenario.thumb);
    assert!(
        end[0] > start[0] + 1.0,
        "con offset máximo el thumb debe avanzar: {start:?} → {end:?}"
    );

    // Offset a la mitad: proporción offset/max = 0.5 sobre el recorrido.
    scenario
        .tree
        .set_scroll_offset(scenario.target, [max * 0.5, 0.0]);
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let mid = thumb_track_offset(&scenario.tree, scenario.track, scenario.thumb);
    let expected_mid = start[0] + (end[0] - start[0]) * 0.5;
    assert!(
        (mid[0] - expected_mid).abs() <= 1.0,
        "offset/max a mitad debe dejar el thumb a mitad del recorrido: \
         {mid:?} vs esperado {expected_mid} (inicio {start:?}, fin {end:?})"
    );

    // Volver a 0 regresa al inicio.
    scenario.tree.set_scroll_offset(scenario.target, [0.0, 0.0]);
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let back = thumb_track_offset(&scenario.tree, scenario.track, scenario.thumb);
    assert!(
        (back[0] - start[0]).abs() <= 0.5,
        "volver a offset 0 debe devolver el thumb al inicio: {back:?} vs {start:?}"
    );
}

/// 3. Arrastrar el thumb `total` px sobre el eje mueve el offset del target
///    proporcionalmente: `new = offset_start + total · max / (track_len −
///    thumb_len)`. Al soltar (`Ended`) el thumb recupera su paint normal.
#[test]
fn thumb_drag_moves_target_offset_proportionally() {
    let mut scenario = build_scenario(Orientation::Horizontal, 6);
    let max = scenario.tree.scroll_max(scenario.target)[0];
    let track_len = layout_of(&scenario.tree, scenario.track).size.width;
    let thumb_len = layout_of(&scenario.tree, scenario.thumb).size.width;
    let travel = track_len - thumb_len;
    assert!(
        travel > 1.0,
        "el recorrido del thumb debe ser positivo: {travel}"
    );

    let base_paint = scenario.tree.paint(scenario.thumb).clone();

    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Started, [0.0, 0.0], [0.0, 0.0]),
    );
    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Moved, [125.0, 0.0], [125.0, 0.0]),
    );

    let offset = scenario.tree.scroll_offset(scenario.target)[0];
    let expected = 125.0 * max / travel;
    assert!(
        (offset - expected).abs() <= 2.0,
        "125 px de drag sobre un recorrido de {travel} px deben dar offset \
         {expected}, fue {offset} (max {max})"
    );
    assert!(
        offset > 0.0 && offset <= max,
        "el offset debe quedar dentro de 0..=max: {offset}"
    );

    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Ended, [0.0, 0.0], [125.0, 0.0]),
    );
    assert_eq!(
        scenario.tree.paint(scenario.thumb),
        &base_paint,
        "Ended debe devolver el thumb a su paint normal"
    );
}

/// 4. Estados de paint del drag: durante el gesto el thumb usa el color activo
///    (`thumb_active`), al `Ended` vuelve al color base. Sin handlers de click
///    registrados el drag no dispara ningún click ni rompe el árbol.
#[test]
fn drag_suppressed_click_and_paint_states() {
    let mut scenario = build_scenario(Orientation::Horizontal, 6);
    let base_paint = scenario.tree.paint(scenario.thumb).clone();

    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Started, [0.0, 0.0], [0.0, 0.0]),
    );
    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Moved, [10.0, 0.0], [10.0, 0.0]),
    );

    let active_paint = scenario.tree.paint(scenario.thumb).clone();
    assert_ne!(
        active_paint, base_paint,
        "durante el drag el thumb debe usar el paint activo, no el base"
    );

    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Ended, [0.0, 0.0], [10.0, 0.0]),
    );
    assert_eq!(
        scenario.tree.paint(scenario.thumb),
        &base_paint,
        "al soltar, el thumb debe volver al paint base"
    );

    // El gesto SÍ movió el scroll (el drag funcionó). No registramos handlers
    // de click: el drag no necesita dispararlos y, al no existir, tampoco puede
    // romper el árbol (si algo fallara, las lecturas siguientes entrarían en
    // pánico).
    assert!(
        scenario.tree.scroll_offset(scenario.target)[0] > 0.0,
        "el drag debe haber movido el offset del target"
    );
    assert_eq!(
        scenario.tree.style(scenario.thumb).display,
        Display::Flex,
        "el thumb sigue visible tras el gesto"
    );
}

/// 5. `Orientation::Vertical` usa el eje Y: con un target columna y overflow
///    solo en Y, un drag `total = [0, d]` mueve `offset[1]` con la misma
///    proporción y deja `offset[0]` intacto en 0.
#[test]
fn vertical_orientation_uses_y_axis() {
    let mut scenario = build_scenario(Orientation::Vertical, 6);

    let max = scenario.tree.scroll_max(scenario.target);
    assert!(
        max[1] > 0.0,
        "la columna de 6 hijos de 100 debe desbordar en Y: {max:?}"
    );
    assert!(
        max[0].abs() <= 0.5,
        "los hijos miden 150 de ancho en un target de 400: sin overflow X, fue {max:?}"
    );

    let track_len = layout_of(&scenario.tree, scenario.track).size.height;
    let thumb_len = layout_of(&scenario.tree, scenario.thumb).size.height;
    let travel = track_len - thumb_len;
    assert!(
        travel > 1.0,
        "el recorrido vertical del thumb debe ser positivo: {travel}"
    );

    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Started, [0.0, 0.0], [0.0, 0.0]),
    );
    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Moved, [0.0, 100.0], [0.0, 100.0]),
    );

    let offset = scenario.tree.scroll_offset(scenario.target);
    let expected = 100.0 * max[1] / travel;
    assert!(
        (offset[1] - expected).abs() <= 2.0,
        "100 px de drag vertical sobre {travel} px de recorrido deben dar \
         offset Y {expected}, fue {}",
        offset[1]
    );
    assert!(
        offset[0].abs() <= 0.001,
        "la orientación vertical no debe tocar el eje X, fue {}",
        offset[0]
    );

    scenario.tree.invoke_on_drag(
        scenario.thumb,
        &drag_info(DragPhase::Ended, [0.0, 0.0], [0.0, 100.0]),
    );
}

/// 6. `sync` refleja el crecimiento del contenido: tras añadir un hijo y
///    recomputar layout, `scroll_max` crece, `sync` acorta el thumb y el
///    nuevo largo se observa en `tree.layout(thumb)` tras otro re-layout.
#[test]
fn sync_reflects_content_growth_after_relayout() {
    let mut scenario = build_scenario(Orientation::Horizontal, 6);
    let max_before = scenario.tree.scroll_max(scenario.target)[0];
    let thumb_before = layout_of(&scenario.tree, scenario.thumb).size.width;

    // Un hijo más de 150 px: el overflow X crece en 150 px.
    add_item(&mut scenario.tree, scenario.target);
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let max_after = scenario.tree.scroll_max(scenario.target)[0];
    assert!(
        max_after > max_before + 100.0,
        "el overflow debe crecer al añadir contenido: {max_before} → {max_after}"
    );

    // El sync relee el max y recalcula el largo del thumb; el set_style
    // necesita un re-layout para reflejarse en tree.layout.
    scenario.bar.sync(&mut scenario.tree);
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let thumb_after = layout_of(&scenario.tree, scenario.thumb).size.width;

    assert!(
        thumb_after < thumb_before - 5.0,
        "más contenido = thumb más corto: {thumb_before} → {thumb_after}"
    );
    assert!(
        thumb_after > 0.0,
        "el thumb debe conservar un largo positivo, fue {thumb_after}"
    );
}

/// Geometría observable de un widget (`location` + `size` del layout).
fn layout_geometry(tree: &WidgetTree, id: WidgetId) -> ([f32; 2], [f32; 2]) {
    let layout = layout_of(tree, id);
    (
        [layout.location.x, layout.location.y],
        [layout.size.width, layout.size.height],
    )
}

/// 7. Target eliminado con track y thumb VIVOS: los gestos sobre el thumb
///    huérfano son no-op (sin panic, sin repintar y sin tocar geometría), y el
///    hover tampoco repinta porque la barra ya no representa un scroll vivo.
#[test]
fn drag_with_dead_target_and_live_track_thumb_is_noop() {
    let mut scenario = build_scenario(Orientation::Horizontal, 6);
    let base_paint = scenario.tree.paint(scenario.thumb).clone();

    scenario.tree.remove(scenario.target);
    assert!(!scenario.tree.contains(scenario.target));
    assert!(
        scenario.tree.contains(scenario.track),
        "el track es hermano del target y sigue vivo"
    );
    assert!(
        scenario.tree.contains(scenario.thumb),
        "el thumb cuelga del track vivo"
    );
    scenario.tree.compute_layout(scenario.root, VIEWPORT);

    let style_before = scenario.tree.style(scenario.thumb).clone();
    let layout_before = layout_geometry(&scenario.tree, scenario.thumb);

    // El sync público no entra en pánico con el target muerto y no muta nada.
    scenario.bar.sync(&mut scenario.tree);
    assert_eq!(
        scenario.tree.style(scenario.thumb),
        &style_before,
        "sync no-op no debe tocar el estilo del thumb"
    );
    assert_eq!(
        layout_geometry(&scenario.tree, scenario.thumb),
        layout_before,
        "sync no-op no debe tocar la geometría del thumb"
    );

    // Hover huérfano: no debe usar el paint activo sin target vivo.
    scenario.tree.invoke_on_hover_enter(scenario.thumb);
    assert_eq!(
        scenario.tree.paint(scenario.thumb),
        &base_paint,
        "hover-enter huérfano no repinta"
    );
    scenario.tree.invoke_on_hover_leave(scenario.thumb);
    assert_eq!(
        scenario.tree.paint(scenario.thumb),
        &base_paint,
        "hover-leave huérfano no repinta"
    );

    // Gestos completos sobre el thumb vivo: todos no-op, sin panic.
    for phase in [DragPhase::Started, DragPhase::Moved, DragPhase::Ended] {
        scenario
            .tree
            .invoke_on_drag(scenario.thumb, &drag_info(phase, [75.0, 0.0], [75.0, 0.0]));
    }

    assert_eq!(
        scenario.tree.style(scenario.thumb),
        &style_before,
        "el drag no debe tocar el estilo del thumb huérfano"
    );
    assert_eq!(
        layout_geometry(&scenario.tree, scenario.thumb),
        layout_before,
        "el drag no debe tocar la geometría del thumb huérfano"
    );
    assert_eq!(
        scenario.tree.paint(scenario.thumb),
        &base_paint,
        "el drag no debe repintar el thumb huérfano"
    );
    assert!(scenario.tree.contains(scenario.track));
    assert!(scenario.tree.contains(scenario.thumb));
}

/// 8. Gesto real: `Started` con target vivo, el target muere, `Moved` no
///    mueve/lee nada y `Ended`/`Cancelled` limpian el estado interno y
///    restauran el paint normal del thumb que sigue vivo.
#[test]
fn drag_finish_after_target_dies_mid_gesture_restores_thumb_paint() {
    for phase in [DragPhase::Ended, DragPhase::Cancelled] {
        let mut scenario = build_scenario(Orientation::Horizontal, 6);
        let base_paint = scenario.tree.paint(scenario.thumb).clone();

        scenario.tree.invoke_on_drag(
            scenario.thumb,
            &drag_info(DragPhase::Started, [0.0, 0.0], [0.0, 0.0]),
        );
        assert_ne!(
            scenario.tree.paint(scenario.thumb),
            &base_paint,
            "{phase:?}: Started debe marcar el thumb activo"
        );

        scenario.tree.remove(scenario.target);
        assert!(
            scenario.tree.contains(scenario.thumb),
            "{phase:?}: el thumb debe seguir vivo"
        );
        assert!(!scenario.tree.contains(scenario.target));

        let style_before = scenario.tree.style(scenario.thumb).clone();
        let layout_before = layout_geometry(&scenario.tree, scenario.thumb);
        let active_paint = scenario.tree.paint(scenario.thumb).clone();

        // Moved no puede leer el offset muerto ni mover nada.
        scenario.tree.invoke_on_drag(
            scenario.thumb,
            &drag_info(DragPhase::Moved, [125.0, 0.0], [125.0, 0.0]),
        );
        assert_eq!(
            scenario.tree.paint(scenario.thumb),
            &active_paint,
            "{phase:?}: Moved no debe repintar"
        );
        assert_eq!(
            scenario.tree.style(scenario.thumb),
            &style_before,
            "{phase:?}: Moved no debe tocar el estilo"
        );
        assert_eq!(
            layout_geometry(&scenario.tree, scenario.thumb),
            layout_before,
            "{phase:?}: Moved no debe tocar la geometría"
        );

        scenario
            .tree
            .invoke_on_drag(scenario.thumb, &drag_info(phase, [0.0, 0.0], [125.0, 0.0]));
        assert_eq!(
            scenario.tree.paint(scenario.thumb),
            &base_paint,
            "{phase:?}: la limpieza debe restaurar el paint normal del thumb vivo"
        );
        assert_eq!(
            scenario.tree.style(scenario.thumb),
            &style_before,
            "{phase:?}: la limpieza no debe tocar el estilo"
        );
        assert_eq!(
            layout_geometry(&scenario.tree, scenario.thumb),
            layout_before,
            "{phase:?}: la limpieza no debe tocar la geometría"
        );
    }
}

/// 9. Los ids de la barra son generacionales y locales al árbol: tras eliminar
///    el target viejo y crear uno NUEVO, el drag del thumb viejo no lo alcanza
///    (offset 0, tripwire `on_scroll` a 0), y el target nuevo sigue funcionando.
#[test]
fn stale_ids_do_not_reach_replacement_target() {
    let mut scenario = build_scenario(Orientation::Horizontal, 6);
    let old_target = scenario.target;
    let old_thumb = scenario.thumb;
    let viewport_box = scenario
        .tree
        .parent(scenario.track)
        .expect("el track cuelga del viewport_box");

    scenario.tree.remove(old_target);
    assert!(!scenario.tree.contains(old_target));
    assert!(scenario.tree.contains(old_thumb));

    let new_target = scenario.tree.create_widget(
        Some(viewport_box),
        Style {
            flex_direction: FlexDirection::Row,
            size: Size {
                width: length(400.0),
                height: length(200.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        },
        Paint::None,
    );
    for _ in 0..6 {
        add_item(&mut scenario.tree, new_target);
    }
    scenario.tree.set_scrollable(new_target, true);

    let hits = Rc::new(Cell::new(0usize));
    let hits_cb = Rc::clone(&hits);
    scenario.tree.set_on_scroll(
        new_target,
        Box::new(move |_tree, _offset| hits_cb.set(hits_cb.get() + 1)),
    );

    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let max = scenario.tree.scroll_max(new_target)[0];
    assert!(max > 0.0, "el target nuevo debe desbordar");
    assert_ne!(
        new_target, old_target,
        "los ids generacionales no colisionan"
    );

    // El drag viejo apunta al target muerto: no debe alcanzar al nuevo ni
    // disparar su `on_scroll`.
    for phase in [DragPhase::Started, DragPhase::Moved, DragPhase::Ended] {
        scenario
            .tree
            .invoke_on_drag(old_thumb, &drag_info(phase, [200.0, 0.0], [200.0, 0.0]));
    }
    assert_eq!(
        scenario.tree.scroll_offset(new_target),
        [0.0, 0.0],
        "el drag de la generación vieja no debe mover el target nuevo"
    );
    assert_eq!(
        hits.get(),
        0,
        "la generación vieja no debe disparar el on_scroll del target nuevo"
    );

    // El sync del handle viejo tampoco toca el target nuevo.
    scenario.bar.sync(&mut scenario.tree);
    assert_eq!(scenario.tree.scroll_offset(new_target), [0.0, 0.0]);
    assert_eq!(hits.get(), 0);

    // El target nuevo conserva su propio hook `on_scroll` programático.
    scenario.tree.set_scroll_offset(new_target, [max, 0.0]);
    assert_eq!(
        hits.get(),
        1,
        "el callback del target nuevo sí debe dispararse"
    );
    assert!(
        (scenario.tree.scroll_offset(new_target)[0] - max).abs() <= 0.5,
        "el target nuevo debe moverse con normalidad"
    );
}

/// 10. Track o thumb eliminados con el target VIVO: el sync público es no-op,
///     la ruta programática `set_scroll_offset` → `on_scroll` sigue moviendo el
///     offset sin panic y un callback NUEVO del usuario no se pisa (la barra no
///     re-engancha su `on_scroll`).
#[test]
fn removing_thumb_or_track_keeps_target_scrollable_and_sync_noops() {
    for remove_track in [false, true] {
        let mut scenario = build_scenario(Orientation::Horizontal, 6);
        let max = scenario.tree.scroll_max(scenario.target)[0];
        assert!(max > 0.0, "el escenario debe tener overflow");

        let removed = if remove_track {
            scenario.track
        } else {
            scenario.thumb
        };
        scenario.tree.remove(removed);
        assert!(!scenario.tree.contains(removed));
        assert!(
            scenario.tree.contains(scenario.target),
            "el target debe seguir vivo"
        );
        if remove_track {
            assert!(
                !scenario.tree.contains(scenario.thumb),
                "el thumb cae con su track"
            );
        } else {
            assert!(
                scenario.tree.contains(scenario.track),
                "el track sobrevive a su thumb"
            );
        }

        // Sync público: no-op sin panic y sin tocar el offset.
        scenario.bar.sync(&mut scenario.tree);
        assert_eq!(
            scenario.tree.scroll_offset(scenario.target),
            [0.0, 0.0],
            "sync no-op no debe tocar el offset"
        );

        // Ruta programática: el hook `on_scroll` viejo llama a un sync no-op,
        // pero el offset del target vivo avanza igual.
        scenario
            .tree
            .set_scroll_offset(scenario.target, [max * 0.5, 0.0]);
        assert!(
            (scenario.tree.scroll_offset(scenario.target)[0] - max * 0.5).abs() <= 0.5,
            "el offset del target vivo debe seguir avanzando"
        );

        // Un callback NUEVO del usuario no se pisa.
        let hits = Rc::new(Cell::new(0usize));
        let hits_cb = Rc::clone(&hits);
        scenario.tree.set_on_scroll(
            scenario.target,
            Box::new(move |_tree, _offset| hits_cb.set(hits_cb.get() + 1)),
        );
        scenario.tree.set_scroll_offset(scenario.target, [max, 0.0]);
        assert_eq!(
            hits.get(),
            1,
            "el callback nuevo del usuario debe dispararse"
        );
        assert!(
            (scenario.tree.scroll_offset(scenario.target)[0] - max).abs() <= 0.5,
            "el offset debe llegar al máximo"
        );

        // Repetir el sync no resucita widgets ni pisa el callback.
        scenario.bar.sync(&mut scenario.tree);
        assert!(!scenario.tree.contains(removed));
        assert_eq!(hits.get(), 1);
        scenario.tree.set_scroll_offset(scenario.target, [0.0, 0.0]);
        assert_eq!(
            hits.get(),
            2,
            "sync no debe pisar el callback nuevo del usuario"
        );
    }
}

/// 11. `clear` total: el handle viejo y los eventos sobre ids muertos son
///     no-op en silencio y no recrean widgets.
///
/// No se cubre el caso "clear con el track aún vivo": no es expresable con la
/// semántica de `clear` (elimina todos los widgets).
#[test]
fn cleared_tree_makes_handle_and_stale_events_noops() {
    let mut scenario = build_scenario(Orientation::Vertical, 6);
    let track = scenario.track;
    let thumb = scenario.thumb;
    let target = scenario.target;

    scenario.tree.clear();
    assert_eq!(scenario.tree.stats().total, 0, "clear deja el árbol vacío");
    assert!(!scenario.tree.contains(track));
    assert!(!scenario.tree.contains(thumb));
    assert!(!scenario.tree.contains(target));

    scenario.bar.sync(&mut scenario.tree);
    for phase in [
        DragPhase::Started,
        DragPhase::Moved,
        DragPhase::Ended,
        DragPhase::Cancelled,
    ] {
        scenario
            .tree
            .invoke_on_drag(thumb, &drag_info(phase, [10.0, 10.0], [10.0, 10.0]));
    }

    assert_eq!(
        scenario.tree.stats().total,
        0,
        "los no-op no deben recrear widgets"
    );
}

// ----------------------------------------------------------------------
// 1F. Dos barras (V + H) sobre el MISMO target: reserva de esquina,
// visibilidad dinámica del par y drag hasta los extremos exactos.
// ----------------------------------------------------------------------

/// Escenario con DOS barras visibles sobre el mismo target: `viewport_box`
/// 400×200, target con 6 hijos de 150×100 (overflow X 500 e Y 400).
struct PairScenario {
    tree: WidgetTree,
    root: WidgetId,
    parent: WidgetId,
    target: WidgetId,
    vbar: ScrollBar,
    vtrack: WidgetId,
    vthumb: WidgetId,
    hbar: ScrollBar,
    htrack: WidgetId,
    hthumb: WidgetId,
}

fn build_pair_scenario() -> PairScenario {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::None,
    );
    let parent = tree.create_widget(
        Some(root),
        Style {
            position: Position::Relative,
            size: Size {
                width: length(400.0),
                height: length(200.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        },
        Paint::None,
    );
    let target = tree.create_widget(
        Some(parent),
        Style {
            flex_direction: FlexDirection::Row,
            size: Size {
                width: length(400.0),
                height: length(200.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        },
        Paint::None,
    );
    // Hijos altos (150×300): 6 en fila dan overflow en X (900 > 400) y en Y
    // (300 > 200), necesario para que las dos barras Auto estén visibles.
    for _ in 0..6 {
        tree.create_widget(
            Some(target),
            Style {
                size: Size {
                    width: length(150.0),
                    height: length(300.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
    }
    tree.set_scrollable(target, true);
    tree.compute_layout(root, VIEWPORT);

    let vbar = ScrollBar::attach(
        &mut tree,
        parent,
        target,
        Orientation::Vertical,
        ScrollBarOpts::default(),
    );
    let (vtrack, vthumb) = vbar.widgets();
    let hbar = ScrollBar::attach(
        &mut tree,
        parent,
        target,
        Orientation::Horizontal,
        ScrollBarOpts::default(),
    );
    let (htrack, hthumb) = hbar.widgets();

    // Estabilizar: el style emitido por cada sync exige otro compute.
    for _ in 0..2 {
        tree.compute_layout(root, VIEWPORT);
        vbar.sync(&mut tree);
        hbar.sync(&mut tree);
    }
    tree.compute_layout(root, VIEWPORT);

    PairScenario {
        tree,
        root,
        parent,
        target,
        vbar,
        vtrack,
        vthumb,
        hbar,
        htrack,
        hthumb,
    }
}

/// Rect absoluto `(origen, tamaño)` de un widget.
fn rect_of(tree: &WidgetTree, id: WidgetId) -> ([f32; 2], [f32; 2]) {
    let layout = layout_of(tree, id);
    (
        abs_location(tree, id),
        [layout.size.width, layout.size.height],
    )
}

/// Px de un `Dimension` absoluto.
fn dimension_px(value: Dimension) -> f32 {
    match value.expand() {
        ExpandedDimension::Length(px) => px,
        _ => panic!("se esperaba un largo absoluto en px"),
    }
}

/// `overflow_1f_` V y H visibles sobre el mismo target: sus tracks son
/// disjuntos (la vertical cede el grosor de la H abajo y la H el de la V a la
/// derecha), sin que ninguno pierda su borde exterior.
#[test]
fn overflow_1f_vertical_and_horizontal_tracks_do_not_overlap() {
    let scenario = build_pair_scenario();
    let (v_origin, v_size) = rect_of(&scenario.tree, scenario.vtrack);
    let (h_origin, h_size) = rect_of(&scenario.tree, scenario.htrack);
    let (parent_origin, parent_size) = rect_of(&scenario.tree, scenario.parent);

    assert_eq!(v_size, [10.0, 190.0], "V: grosor 10 y alto 200 − 10");
    assert_eq!(h_size, [390.0, 10.0], "H: alto 10 y ancho 400 − 10");
    assert!(
        v_origin[1] + v_size[1] <= h_origin[1] + 0.5,
        "el track V no debe invadir la franja H: V={v_origin:?}/{v_size:?} H={h_origin:?}/{h_size:?}"
    );
    assert!(
        h_origin[0] + h_size[0] <= v_origin[0] + 0.5,
        "el track H no debe invadir la franja V: V={v_origin:?}/{v_size:?} H={h_origin:?}/{h_size:?}"
    );
    assert!(
        (v_origin[0] + v_size[0] - (parent_origin[0] + parent_size[0])).abs() <= 0.5,
        "V conserva el borde derecho del parent"
    );
    assert!(
        (h_origin[1] + h_size[1] - (parent_origin[1] + parent_size[1])).abs() <= 0.5,
        "H conserva el borde inferior del parent"
    );
}

/// `scrollbar_1f_` Con una sola barra visible no hay reserva: el track usa
/// todo el eje del parent.
#[test]
fn scrollbar_1f_solo_vertical_uses_full_track() {
    let scenario = build_scenario(Orientation::Vertical, 6);
    let track = layout_of(&scenario.tree, scenario.track);
    assert_eq!(track.size.height, 200.0, "sin pareja H, alto completo");
    assert_eq!(
        scenario.tree.style(scenario.track).inset.bottom,
        length(0.0),
        "sin pareja H, bottom = 0"
    );
}

/// `scrollbar_1f_` Ocultar la H (visibilidad efectiva) libera la esquina de la
/// V en el mismo pase post-layout, sin esperar a que la V vuelva a sincronizar.
#[test]
fn scrollbar_1f_hiding_horizontal_frees_vertical_corner() {
    let mut scenario = build_pair_scenario();
    assert_eq!(
        layout_of(&scenario.tree, scenario.vtrack).size.height,
        190.0,
        "con H visible la V reserva 10 px"
    );

    scenario.hbar.set_visibility(ScrollBarVisibility::Hidden);
    scenario.tree.run_post_layout_hooks();
    assert_eq!(
        scenario.tree.style(scenario.htrack).display,
        Display::None,
        "H oculta"
    );
    assert_eq!(
        scenario.tree.style(scenario.vtrack).inset.bottom,
        length(0.0),
        "la H oculta libera la esquina de la V"
    );

    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    scenario.vbar.sync(&mut scenario.tree);
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    assert_eq!(
        layout_of(&scenario.tree, scenario.vtrack).size.height,
        200.0,
        "la V recupera el alto completo"
    );
    // `style` guarda el largo fraccionario de la fórmula; el layout final lo
    // redondea a px enteros (`round_layout`). Se comprueban ambos con la misma
    // fuente: fórmula para `style` y su redondeo para el layout.
    let expected_thumb = 200.0 * 200.0 / (200.0 + 100.0);
    assert_eq!(
        dimension_px(scenario.tree.style(scenario.vthumb).size.height),
        expected_thumb,
        "el thumb V se recalcula con el track liberado"
    );
    assert_eq!(
        layout_of(&scenario.tree, scenario.vthumb).size.height,
        expected_thumb.round(),
        "el layout redondea el largo del thumb a px enteros"
    );
}

/// `scrollbar_1f_` El drag alcanza exactamente 0 y max_offset en ambos ejes
/// pese a que cada track está reducido por la barra perpendicular.
#[test]
fn scrollbar_1f_pair_drag_reaches_exact_extremes() {
    let mut scenario = build_pair_scenario();
    let max = scenario.tree.scroll_max(scenario.target);
    assert_eq!(max, [500.0, 100.0], "fixture: overflow en ambos ejes");

    // Vertical: arrastre enorme hacia arriba y hacia abajo.
    for (total, expected) in [(-10_000.0_f32, 0.0_f32), (10_000.0, max[1])] {
        scenario.tree.invoke_on_drag(
            scenario.vthumb,
            &drag_info(DragPhase::Started, [0.0, 0.0], [0.0, 0.0]),
        );
        scenario.tree.invoke_on_drag(
            scenario.vthumb,
            &drag_info(DragPhase::Moved, [0.0, total], [0.0, total]),
        );
        assert_eq!(
            scenario.tree.scroll_offset(scenario.target)[1],
            expected,
            "drag V total {total} debe dar offset Y exacto {expected}"
        );
        scenario.tree.invoke_on_drag(
            scenario.vthumb,
            &drag_info(DragPhase::Ended, [0.0, 0.0], [0.0, total]),
        );
    }
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    // El layout final está redondeado a px enteros: se compara el extremo
    // renderizado del thumb con el del track (misma fuente redondeada), que es
    // lo que debe coincidir exactamente en offset máximo.
    let (v_track_origin, v_track_size) = rect_of(&scenario.tree, scenario.vtrack);
    let (v_thumb_origin, v_thumb_size) = rect_of(&scenario.tree, scenario.vthumb);
    assert!(
        (v_thumb_origin[1] + v_thumb_size[1] - (v_track_origin[1] + v_track_size[1])).abs() <= 0.5,
        "offset = max deja el thumb V exactamente al final del track reducido: \
         thumb {v_thumb_origin:?}/{v_thumb_size:?} track {v_track_origin:?}/{v_track_size:?}"
    );

    // Horizontal: mismo contrato en X.
    for (total, expected) in [(-10_000.0_f32, 0.0_f32), (10_000.0, max[0])] {
        scenario.tree.invoke_on_drag(
            scenario.hthumb,
            &drag_info(DragPhase::Started, [0.0, 0.0], [0.0, 0.0]),
        );
        scenario.tree.invoke_on_drag(
            scenario.hthumb,
            &drag_info(DragPhase::Moved, [total, 0.0], [total, 0.0]),
        );
        assert_eq!(
            scenario.tree.scroll_offset(scenario.target)[0],
            expected,
            "drag H total {total} debe dar offset X exacto {expected}"
        );
        scenario.tree.invoke_on_drag(
            scenario.hthumb,
            &drag_info(DragPhase::Ended, [0.0, 0.0], [total, 0.0]),
        );
    }
    scenario.tree.compute_layout(scenario.root, VIEWPORT);
    let (h_track_origin, h_track_size) = rect_of(&scenario.tree, scenario.htrack);
    let (h_thumb_origin, h_thumb_size) = rect_of(&scenario.tree, scenario.hthumb);
    assert!(
        (h_thumb_origin[0] + h_thumb_size[0] - (h_track_origin[0] + h_track_size[0])).abs() <= 0.5,
        "offset = max deja el thumb H exactamente al final del track reducido: \
         thumb {h_thumb_origin:?}/{h_thumb_size:?} track {h_track_origin:?}/{h_track_size:?}"
    );
}

/// `scrollbar_1f_` El thumb es proporcional a la fórmula usando el track YA
/// reducido por la barra perpendicular, en ambos ejes.
#[test]
fn scrollbar_1f_thumb_proportional_with_reduced_track() {
    let scenario = build_pair_scenario();
    let v_track = layout_of(&scenario.tree, scenario.vtrack).size.height;
    let h_track = layout_of(&scenario.tree, scenario.htrack).size.width;
    let max = scenario.tree.scroll_max(scenario.target);
    assert_eq!(v_track, 190.0);
    assert_eq!(h_track, 390.0);

    assert_eq!(
        dimension_px(scenario.tree.style(scenario.vthumb).size.height),
        v_track * v_track / (v_track + max[1]),
        "thumb V = L²/(L+max) con L reducido"
    );
    assert_eq!(
        dimension_px(scenario.tree.style(scenario.hthumb).size.width),
        h_track * h_track / (h_track + max[0]),
        "thumb H = L²/(L+max) con L reducido"
    );
}
