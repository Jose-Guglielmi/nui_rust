//! Regresión headless: RECOMPUTE de layout inmediato tras Borrar y tras cada
//! paso de historial (undo/redo) del ejemplo `canvas_editor`.
//!
//! Este archivo incluye el MISMO escenario que el ejemplo mediante `#[path]`
//! (`examples/support/canvas_editor_scenario.rs`) y no abre ventana ni toca
//! GPU/winit: el límite de integración es el `WidgetTree`, igual que en
//! `tests/canvas_editor.rs` y `tests/canvas_editor_history.rs`.
//!
//! # Por qué existen estos tests
//!
//! Un usuario real reportó un pánico al pulsar "Borrar" en el ejemplo: el
//! stack del pánico recorre
//!
//! ```text
//! RoundTree::get_unrounded_layout  (engine/src/tree.rs:3329)
//!   -> taffy 0.15.1 round_layout   (taffy src/compute/mod.rs:375)
//!   -> WidgetTree::compute_layout  (engine/src/tree.rs:1403, llamada a round_layout)
//!   -> render_frame de la app
//! ```
//!
//! Las suites existentes (`canvas_editor.rs`, `canvas_editor_history.rs`)
//! ejercitan crear/borrar/undo/redo PERO no vuelven a computar el layout
//! inmediatamente después de cada mutación; el loop real de la app SÍ lo hace
//! en cada frame (`render_frame`). Estos tests cubren exactamente ese hueco:
//! click real (`try_invoke_on_click`) seguido de `compute_layout` con la
//! `VIEWPORT` del escenario, que es el camino del pánico reportado.
//!
//! # Contrato observado
//!
//! * Tras cada mutación (crear/borrar/undo/redo) el árbol está dirty:
//!   `needs_layout(VIEWPORT) == true`. Tras cada `compute_layout` el árbol
//!   queda limpio: `needs_layout(VIEWPORT) == false`. La señal de dirty es
//!   `needs_layout`; el bool que devuelve `compute_layout` ("corrió") NO se
//!   usa como claim de dirty.
//! * Después del recompute el layout debe seguir siendo CONSULTABLE sin
//!   pánico: modelos, `WidgetId` (muerte de los borrados, ids nuevos de los
//!   restaurados), orden de hijos del canvas (z-order) y recuento coherentes.
//! * SIN `catch_unwind`: si `compute_layout` paniquea (id obsoleto en
//!   `get_unrounded_layout`, como en el reporte), el test muere ahí — ese
//!   rojo ES la reproducción. Los asserts posteriores al recompute se
//!   mantienen a propósito para que, con el fix del core, el test sea una
//!   regresión verde significativa y no un humo-test.

#[path = "../examples/support/canvas_editor_scenario.rs"]
mod canvas_editor_scenario;

use engine::WidgetId;

use canvas_editor_scenario::{CanvasEditor, VIEWPORT};

/// Dispatch de un click real del árbol sobre un blanco (botón o elemento).
fn click(tree: &mut engine::WidgetTree, id: WidgetId) -> bool {
    tree.try_invoke_on_click(id)
}

/// Keys vivas del modelo leídas EN ORDEN de hijos del canvas (z-order real
/// del árbol, no del Vec del modelo). Cada hijo debe corresponder a algún
/// elemento vivo: un huérfano es un fallo del documento proyectado.
///
/// No hay API para listar todas las keys del modelo, así que cada hijo se
/// traduce probando pertenencia con `element(key)` sobre el rango de keys
/// que estos tests pueden haber creado (monotónicas desde 1).
fn keys_en_orden_z(editor: &CanvasEditor) -> Vec<u64> {
    editor
        .tree
        .children(editor.canvas)
        .iter()
        .map(|child| {
            (1..=16)
                .find(|&key| {
                    editor
                        .element(key)
                        .is_some_and(|element| element.widget == *child)
                })
                .unwrap_or_else(|| {
                    panic!("el hijo {child:?} del canvas no corresponde a ninguna key viva 1..=16")
                })
        })
        .collect()
}

/// Baseline de validez tras un compute: sin señal de dirty pendiente.
fn assert_layout_fresco(editor: &CanvasEditor, contexto: &str) {
    assert!(
        !editor.tree.needs_layout(VIEWPORT),
        "{contexto}: tras compute_layout el árbol NO debe pedir re-layout"
    );
}

/// Tras una mutación (create/borrar/undo/redo) el árbol DEBE estar dirty.
/// Señal de dirty = `needs_layout` (el bool de `compute_layout` es "corrió",
/// no un claim de dirty y no se usa aquí).
fn assert_dirty_tras_mutacion(editor: &CanvasEditor, contexto: &str) {
    assert!(
        editor.tree.needs_layout(VIEWPORT),
        "{contexto}: tras la mutación el árbol DEBE pedir re-layout antes del próximo frame"
    );
}

#[test]
fn recompute_inmediato_tras_borrar_mantiene_layout_valido() {
    let mut editor = CanvasEditor::new();
    editor.compute_layout();
    assert_layout_fresco(&editor, "baseline inicial");

    // Alta real por click: modelo 1, dirty, recompute válido.
    assert!(click(&mut editor.tree, editor.new_button));
    assert_eq!(editor.element_count(), 1, "tras click Nuevo hay 1 elemento");
    assert_eq!(editor.selected_key(), Some(1), "el alta auto-selecciona");
    assert_dirty_tras_mutacion(&editor, "tras click Nuevo");

    editor.compute_layout();
    assert_layout_fresco(&editor, "tras el recompute del alta");
    let viejo = editor
        .element(1)
        .unwrap_or_else(|| panic!("la key 1 existe tras el alta"))
        .widget;

    // Borrado real por click del botón Borrar (camino del reporte del usuario).
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(
        editor.element_count(),
        0,
        "tras click Borrar el modelo queda vacío"
    );
    assert_eq!(editor.selected_key(), None, "borrar limpia la selección");
    assert!(
        !editor.tree.contains(viejo),
        "el WidgetId del elemento borrado debe quedar obsoleto: {viejo:?}"
    );
    assert_dirty_tras_mutacion(&editor, "tras click Borrar");

    // RECOMPUTE inmediato post-delete: el camino que ejecuta `render_frame`
    // en cada frame y que el usuario reportó en pánico
    // (round_layout -> get_unrounded_layout con id obsoleto).
    //
    // SIN catch_unwind: si el core paniquea aquí, el test muere en esta
    // línea (rojo = reproducción del pánico real del usuario).
    editor.compute_layout();

    // Contrato POST-recompute (se conserva aunque arriba haya habido pánico
    // en la corrida roja): layout consultable y coherente con el modelo.
    assert_layout_fresco(&editor, "tras el recompute post-Borrar");
    assert_eq!(
        editor.tree.children(editor.canvas),
        &[] as &[WidgetId],
        "el canvas no debe proyectar hijos tras borrar el único elemento"
    );
    assert_eq!(
        editor.element_count(),
        0,
        "el modelo sigue vacío tras el recompute"
    );
}

#[test]
fn recompute_tras_cada_paso_de_historial_conserva_modelo_orden_y_senal_dirty() {
    let mut editor = CanvasEditor::new();

    // A (key 1) y B (key 2) con layout inicial válido.
    assert!(click(&mut editor.tree, editor.new_button)); // A: key 1
    assert!(click(&mut editor.tree, editor.new_button)); // B: key 2
    editor.compute_layout();
    assert_layout_fresco(&editor, "baseline con A y B");
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(2),
        "el último alta queda seleccionado"
    );
    assert_eq!(keys_en_orden_z(&editor), [1, 2], "z-order inicial [A, B]");
    let a_v1 = editor.element(1).expect("A existe").widget;
    let b_v1 = editor.element(2).expect("B existe").widget;

    // undo B: A permanece, B muere; recompute inmediato post-historial.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_dirty_tras_mutacion(&editor, "tras undo de B");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute del undo de B");
    assert_eq!(editor.element_count(), 1, "undo de B deja solo A");
    assert_eq!(
        editor.selected_key(),
        Some(1),
        "undo de B restaura la selección de A"
    );
    assert_eq!(keys_en_orden_z(&editor), [1], "z-order tras undo de B");
    assert!(!editor.tree.contains(b_v1), "el id de B murió con el undo");
    assert_eq!(
        editor.element(1).expect("A sigue vivo").widget,
        a_v1,
        "A se reutiliza"
    );

    // undo A: canvas vacío.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_dirty_tras_mutacion(&editor, "tras undo de A");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute del undo de A");
    assert_eq!(editor.element_count(), 0, "undo de A vacía el modelo");
    assert_eq!(
        editor.selected_key(),
        None,
        "sin elementos no hay selección"
    );
    assert_eq!(
        keys_en_orden_z(&editor),
        &[][..],
        "canvas sin hijos proyectados"
    );
    assert!(!editor.tree.contains(a_v1), "el id de A murió con el undo");

    // redo A: la key 1 se restaura con WidgetId NUEVO (los snapshots no
    // guardan ids).
    assert!(click(&mut editor.tree, editor.redo_button));
    assert_dirty_tras_mutacion(&editor, "tras redo de A");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute del redo de A");
    assert_eq!(editor.element_count(), 1);
    assert_eq!(
        editor.selected_key(),
        Some(1),
        "redo de A restaura su selección"
    );
    assert_eq!(keys_en_orden_z(&editor), [1]);
    let a_v2 = editor.element(1).expect("A restaurada").widget;
    assert_ne!(a_v2, a_v1, "A restaurada estrena WidgetId");
    assert!(
        !editor.tree.contains(a_v1),
        "el id viejo de A sigue obsoleto"
    );

    // redo B: documento [A, B] otra vez, B con id nuevo.
    assert!(click(&mut editor.tree, editor.redo_button));
    assert_dirty_tras_mutacion(&editor, "tras redo de B");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute del redo de B");
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(2),
        "redo de B restaura su selección"
    );
    assert_eq!(
        keys_en_orden_z(&editor),
        [1, 2],
        "z-order restaurado [A, B]"
    );
    let b_v2 = editor.element(2).expect("B restaurada").widget;
    assert_ne!(b_v2, b_v1, "B restaurada estrena WidgetId");
    assert!(
        !editor.tree.contains(b_v1),
        "el id viejo de B sigue obsoleto"
    );

    // Borrar (B está seleccionada): recompute inmediato post-delete, el
    // mismo camino del pánico reportado.
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_dirty_tras_mutacion(&editor, "tras click Borrar");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute post-Borrar");
    assert_eq!(
        editor.element_count(),
        1,
        "Borrar elimina solo la selección"
    );
    assert_eq!(editor.selected_key(), None);
    assert_eq!(keys_en_orden_z(&editor), [1], "A sobrevive al borrado de B");
    assert!(
        !editor.tree.contains(b_v2),
        "el id de B (v2) murió con Borrar"
    );

    // Undo del borrado: B vuelve con OTRO id nuevo; orden [A, B] intacto.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_dirty_tras_mutacion(&editor, "tras undo que restaura B");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute del undo que restaura B");
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(2),
        "undo restaura la selección de B"
    );
    assert_eq!(
        keys_en_orden_z(&editor),
        [1, 2],
        "orden [A, B] tras restaurar B"
    );
    let b_v3 = editor.element(2).expect("B restaurada de nuevo").widget;
    assert_ne!(b_v3, b_v1, "B no recicla el id v1");
    assert_ne!(b_v3, b_v2, "B no recicla el id v2");
    assert!(!editor.tree.contains(b_v2), "el id v2 de B sigue obsoleto");

    // Redo del borrado: B muere otra vez (su id v3 queda obsoleto) y el
    // árbol queda proyectando solo A.
    assert!(click(&mut editor.tree, editor.redo_button));
    assert_dirty_tras_mutacion(&editor, "tras redo del borrado");
    editor.compute_layout();
    assert_layout_fresco(&editor, "tras recompute del redo del borrado");
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(keys_en_orden_z(&editor), [1]);
    assert!(
        !editor.tree.contains(b_v3),
        "el id v3 de B murió con el redo"
    );
    assert_eq!(
        editor.element(1).expect("A sigue vivo").widget,
        a_v2,
        "A conserva su id v2"
    );
}
