//! Secuencias de historial del ejemplo `canvas_editor`.
//!
//! Estos tests incluyen el MISMO escenario que el ejemplo mediante `#[path]`
//! (`examples/support/canvas_editor_scenario.rs`) y despachan los entrypoints
//! reales del árbol: `try_invoke_on_click` para botones/elementos/canvas,
//! `invoke_on_drag` para un gesto confirmado y `invoke_on_key` para comprobar
//! que un `WidgetId` restaurado no conserva handlers viejos. No construyen
//! `WindowEvent` de winit ni abren ventana/GPU: el límite de integración es el
//! `WidgetTree`, no el loop de eventos de la plataforma.
//!
//! El foco de estos tests son las SECUENCIAS de undo/redo (restauración por
//! key, orden de hijos, selección/foco y redo invalidado por una rama nueva).
//! Los casos básicos de creación, click, drag y atajos ya viven en
//! `tests/canvas_editor.rs`; aquí no se duplican.
//!
//! Contrato del historial que se observa:
//!
//! * Un snapshot guarda la `key` lógica y los atributos del documento
//!   (posición, tamaño, color y selección), NUNCA el `WidgetId`.
//! * Al restaurar una key borrada se conserva la key pero se estrena
//!   `WidgetId` (y callbacks nuevos): los ids viejos son no-op.
//! * Los elementos que siguen vivos se reutilizan y `set_children` restaura el
//!   orden exacto del canvas (z-order).
//! * `next_key` no rebobina: una rama nueva tras undo usa keys monotónicas.
//! * Las comparaciones de `f32` usan una épsilon local; no se exige igualdad
//!   bit a bit.

#[path = "../examples/support/canvas_editor_scenario.rs"]
mod canvas_editor_scenario;

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::{DragInfo, DragPhase, WidgetId, WidgetTree};

use canvas_editor_scenario::CanvasEditor;

/// Tolerancia para atributos `f32` del documento.
const EPS: f32 = 1e-4;

/// Proyección observable del documento sin `WidgetId`; incluye solo lo que un
/// snapshot de historial debe conservar.
#[derive(Clone, Copy, Debug)]
struct ElementView {
    key: u64,
    pos: [f32; 2],
    size: [f32; 2],
    color: [f32; 4],
}

fn element_view(editor: &CanvasEditor, key: u64) -> ElementView {
    let element = editor
        .element(key)
        .unwrap_or_else(|| panic!("se esperaba viva la key {key}"));
    ElementView {
        key,
        pos: element.pos,
        size: element.size,
        color: element.color,
    }
}

fn click(tree: &mut WidgetTree, id: WidgetId) -> bool {
    tree.try_invoke_on_click(id)
}

fn delete_key() -> KeyInfo {
    KeyInfo {
        key: EngineKey::Delete,
        text: None,
        modifiers: KeyModifiers::default(),
    }
}

fn drag(tree: &mut WidgetTree, id: WidgetId, phase: DragPhase, total: [f32; 2]) {
    tree.invoke_on_drag(
        id,
        &DragInfo {
            phase,
            position: total,
            delta: total,
            total,
            modifiers: KeyModifiers::default(),
        },
    );
}

fn assert_vec2_close(actual: [f32; 2], expected: [f32; 2], context: &str) {
    assert!(
        (actual[0] - expected[0]).abs() <= EPS && (actual[1] - expected[1]).abs() <= EPS,
        "{context}: se esperaba {expected:?}, llegó {actual:?}"
    );
}

fn assert_color_close(actual: [f32; 4], expected: [f32; 4], context: &str) {
    assert!(
        actual
            .iter()
            .zip(expected.iter())
            .all(|(actual, expected)| (*actual - *expected).abs() <= EPS),
        "{context}: color esperado {expected:?}, llegó {actual:?}"
    );
}

fn assert_view_eq(actual: ElementView, expected: ElementView, context: &str) {
    assert_eq!(actual.key, expected.key, "{context}: key");
    assert_vec2_close(actual.pos, expected.pos, context);
    assert_vec2_close(actual.size, expected.size, context);
    assert_color_close(actual.color, expected.color, context);
}

/// Lee los hijos del canvas EN ORDEN y traduce cada `WidgetId` a su key viva.
/// Un hijo que no pertenece a ninguna key candidata es un fallo del documento
/// restaurado (elemento sobrante o z-order corrupto).
fn document_views(editor: &CanvasEditor, keys: &[u64]) -> Vec<ElementView> {
    editor
        .tree
        .children(editor.canvas)
        .iter()
        .map(|child| {
            let key = keys
                .iter()
                .copied()
                .find(|&key| {
                    editor
                        .element(key)
                        .is_some_and(|element| element.widget == *child)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "el hijo {child:?} del canvas no corresponde a ninguna key candidata {keys:?}"
                    )
                });
            element_view(editor, key)
        })
        .collect()
}

fn assert_document(editor: &CanvasEditor, expected: &[ElementView], context: &str) {
    let keys = expected
        .iter()
        .map(|element| element.key)
        .collect::<Vec<_>>();
    let actual = document_views(editor, &keys);
    assert_eq!(
        actual.len(),
        expected.len(),
        "{context}: recuento de hijos del canvas"
    );
    for (actual, expected) in actual.into_iter().zip(expected.iter().copied()) {
        assert_view_eq(actual, expected, context);
    }
}

fn assert_focus_matches_selection(editor: &CanvasEditor) {
    match editor.selected_key() {
        Some(key) => {
            let widget = editor
                .element(key)
                .unwrap_or_else(|| panic!("la selección {key} debe seguir viva"))
                .widget;
            assert_eq!(
                editor.tree.focused(),
                Some(widget),
                "la selección {key} debe tener el foco dentro del editor"
            );
        }
        None => assert_eq!(
            editor.tree.focused(),
            Some(editor.canvas),
            "sin selección el foco debe quedar en el canvas"
        ),
    }
}

#[test]
fn undo_restaura_key_borrada_con_widget_nuevo_y_redo_borra_solo_esa() {
    let mut editor = CanvasEditor::new();
    let _ = editor.compute_layout();

    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));

    let first = element_view(&editor, 1);
    let second = element_view(&editor, 2);
    let third = element_view(&editor, 3);
    let initial = [first, second, third];
    assert_document(&editor, &initial, "tras crear tres elementos");

    // Seleccionar el elemento intermedio con un click real del árbol.
    let old_second = editor.element(2).expect("la key 2 existe antes de borrar");
    assert!(click(&mut editor.tree, old_second.widget));
    assert_eq!(editor.selected_key(), Some(2));
    assert_focus_matches_selection(&editor);

    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert!(!editor.tree.contains(old_second.widget));
    assert_document(&editor, &[first, third], "tras borrar la key intermedia");

    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 3);
    let restored = editor.element(2).expect("el undo restaura la key 2");
    assert_ne!(
        restored.widget, old_second.widget,
        "el snapshot no guarda WidgetId: la key restaurada estrena widget"
    );
    assert_eq!(
        editor.selected_key(),
        Some(2),
        "el undo restaura también la selección previa al borrado"
    );
    assert_eq!(editor.tree.focused(), Some(restored.widget));
    assert_focus_matches_selection(&editor);
    assert_document(
        &editor,
        &initial,
        "undo: orden exacto de hijos y atributos por key",
    );

    // Los callbacks del id viejo murieron con el widget. Ninguno debe tocar al
    // elemento restaurado (modelo, selección ni foco).
    assert!(!click(&mut editor.tree, old_second.widget));
    drag(
        &mut editor.tree,
        old_second.widget,
        DragPhase::Started,
        [0.0, 0.0],
    );
    drag(
        &mut editor.tree,
        old_second.widget,
        DragPhase::Moved,
        [900.0, 900.0],
    );
    drag(
        &mut editor.tree,
        old_second.widget,
        DragPhase::Ended,
        [900.0, 900.0],
    );
    assert!(
        !editor.tree.invoke_on_key(old_second.widget, &delete_key()),
        "un WidgetId restaurado no conserva el handler de teclado viejo"
    );

    assert_eq!(editor.element_count(), 3);
    assert_eq!(editor.selected_key(), Some(2));
    assert_eq!(editor.tree.focused(), Some(restored.widget));
    assert_document(
        &editor,
        &initial,
        "los callbacks del id viejo no tocan la key restaurada",
    );

    // Redo: vuelve al documento posterior al borrado, sin tocar las otras keys.
    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), None);
    assert!(editor.element(2).is_none());
    assert!(!editor.tree.contains(restored.widget));
    assert_document(
        &editor,
        &[first, third],
        "redo: se borra solo la key 2 y se conserva el resto",
    );
}

#[test]
fn secuencia_crear_mover_borrar_undo_multiple_y_redo_conserva_documento_y_foco() {
    let mut editor = CanvasEditor::new();
    let _ = editor.compute_layout();

    assert!(click(&mut editor.tree, editor.new_button)); // A: key 1
    assert!(click(&mut editor.tree, editor.new_button)); // B: key 2

    let a_base = element_view(&editor, 1);
    let b_view = element_view(&editor, 2);
    let after_both = [a_base, b_view];
    assert_document(&editor, &after_both, "documento tras crear A y B");

    // Un gesto confirmado = UNA entrada de historial.
    let a = editor.element(1).expect("A existe");
    drag(&mut editor.tree, a.widget, DragPhase::Started, [0.0, 0.0]);
    drag(&mut editor.tree, a.widget, DragPhase::Moved, [40.0, 30.0]);
    drag(&mut editor.tree, a.widget, DragPhase::Ended, [40.0, 30.0]);

    let a_moved = element_view(&editor, 1);
    assert_vec2_close(
        a_moved.pos,
        [a_base.pos[0] + 40.0, a_base.pos[1] + 30.0],
        "A se mueve con base + total",
    );
    assert_eq!(editor.selected_key(), Some(1), "el drag selecciona A");
    assert_focus_matches_selection(&editor);
    let after_move = [a_moved, b_view];
    assert_document(&editor, &after_move, "documento tras mover A");

    // Seleccionar B y borrarla: el snapshot del borrado ya incluye la
    // selección de B, no la de A que dejó el drag.
    let b = editor.element(2).expect("B existe");
    assert!(click(&mut editor.tree, b.widget));
    assert_eq!(editor.selected_key(), Some(2));
    assert_focus_matches_selection(&editor);
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    let after_delete = [a_moved];
    assert_document(&editor, &after_delete, "documento tras borrar B");

    // Undo 1: se deshace SOLO el borrado; A sigue movido y B vuelve.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(2),
        "undo del borrado restaura la selección de B"
    );
    assert_focus_matches_selection(&editor);
    assert_document(
        &editor,
        &after_move,
        "undo del borrado conserva A movido y restaura B",
    );

    // Undo 2: se deshace SOLO el movimiento; la creación de B se conserva.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(1),
        "undo del movimiento restaura la selección de A"
    );
    assert_focus_matches_selection(&editor);
    assert_document(
        &editor,
        &after_both,
        "undo del movimiento conserva A en su base y B viva",
    );

    // Undo 3: se deshace SOLO la creación de B.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(1));
    assert_focus_matches_selection(&editor);
    assert_document(&editor, &[a_base], "undo de la creación de B conserva A");

    // Undo 4: se deshace la creación de A.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert_document(
        &editor,
        &[],
        "undo de la creación de A deja el canvas vacío",
    );

    // Redo de toda la pila: cada paso rehace UNA transacción, sin saltarse
    // ninguna ni fusionar el movimiento con el borrado.
    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(1));
    assert_focus_matches_selection(&editor);
    assert_document(&editor, &[a_base], "redo 1 rehace la creación de A");

    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(1),
        "redo de la creación de B conserva la selección de A"
    );
    assert_focus_matches_selection(&editor);
    assert_document(&editor, &after_both, "redo 2 rehace la creación de B");

    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.selected_key(),
        Some(2),
        "redo del movimiento restaura la selección previa al borrado"
    );
    assert_focus_matches_selection(&editor);
    assert_document(&editor, &after_move, "redo 3 rehace el movimiento de A");

    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert_document(&editor, &after_delete, "redo 4 rehace el borrado de B");
}

#[test]
fn rama_nueva_invalida_redo_sin_que_seleccion_o_delete_sin_seleccion_lo_borren() {
    let mut editor = CanvasEditor::new();
    let _ = editor.compute_layout();

    assert!(click(&mut editor.tree, editor.new_button)); // A: key 1
    assert!(click(&mut editor.tree, editor.new_button)); // B: key 2
    let a_view = element_view(&editor, 1);
    let b_view = element_view(&editor, 2);

    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(1));
    assert_focus_matches_selection(&editor);

    // Cambios de selección: no escriben historial.
    assert!(click(&mut editor.tree, editor.canvas));
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    let a_widget = editor.element(1).expect("A sigue vivo").widget;
    assert!(click(&mut editor.tree, a_widget));
    assert_eq!(editor.selected_key(), Some(1));
    assert!(click(&mut editor.tree, editor.canvas));
    assert_eq!(editor.selected_key(), None);

    // Borrar sin selección: el handler corre, pero es no-op de historial y no
    // debe descartar el redo pendiente.
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert_document(
        &editor,
        &[a_view],
        "selección y delete sin selección no tocan el documento",
    );

    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), Some(2));
    assert_focus_matches_selection(&editor);
    assert_document(
        &editor,
        &[a_view, b_view],
        "el redo sobrevive a selección y delete sin selección",
    );

    // Undo de B y rama nueva con C: la key 2 no se reutiliza y el redo de la
    // rama anterior deja de estar disponible.
    //
    // La selección no es una acción de historial: al rehacer B, el documento
    // ACTUAL (A con selección None) entró en la pila de undo. Deshacer ahora
    // restaura A sin selección y deja el foco en el canvas.
    assert!(click(&mut editor.tree, editor.undo_button));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert_focus_matches_selection(&editor);
    assert!(click(&mut editor.tree, editor.new_button));
    let c_view = element_view(&editor, 3);
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), Some(3));
    assert!(
        editor.element(2).is_none(),
        "la rama nueva no reutiliza la key 2"
    );
    assert_focus_matches_selection(&editor);
    assert_document(
        &editor,
        &[a_view, c_view],
        "la rama nueva conserva A y añade C al final del z-order",
    );

    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), Some(3));
    assert!(
        editor.element(2).is_none(),
        "el redo invalidado no resucita la rama anterior"
    );
    assert_focus_matches_selection(&editor);
    assert_document(
        &editor,
        &[a_view, c_view],
        "el redo invalidado no altera el documento",
    );
}

#[test]
fn ciclos_repetidos_de_undo_redo_mantienen_los_nodos_alcanzables() {
    let mut editor = CanvasEditor::new();
    let _ = editor.compute_layout();

    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));

    let baseline_views = [
        element_view(&editor, 1),
        element_view(&editor, 2),
        element_view(&editor, 3),
    ];
    let baseline_stats = editor.tree.stats();
    assert!(
        baseline_stats.reachable >= 3,
        "el árbol debe partir con los tres elementos vivos"
    );

    for cycle in 0..10 {
        for step in 0..3 {
            assert!(
                click(&mut editor.tree, editor.undo_button),
                "ciclo {cycle}, undo {step}: el botón conserva su handler"
            );
        }
        assert_eq!(editor.element_count(), 0, "ciclo {cycle}: undo completo");
        assert_eq!(editor.selected_key(), None);
        assert_eq!(editor.tree.focused(), Some(editor.canvas));
        assert_document(
            &editor,
            &[],
            &format!("ciclo {cycle}: canvas vacío tras deshacer todo"),
        );

        for step in 0..3 {
            assert!(
                click(&mut editor.tree, editor.redo_button),
                "ciclo {cycle}, redo {step}: el botón conserva su handler"
            );
        }
        assert_eq!(editor.element_count(), 3, "ciclo {cycle}: redo completo");
        assert_eq!(editor.selected_key(), Some(3));
        assert_focus_matches_selection(&editor);
        assert_document(
            &editor,
            &baseline_views,
            &format!("ciclo {cycle}: documento restaurado"),
        );

        let stats = editor.tree.stats();
        assert_eq!(
            stats.reachable, baseline_stats.reachable,
            "ciclo {cycle}: los widgets alcanzables desde la raíz no deben acumularse"
        );
        // Este test solo mide el árbol retained. No afirma nada sobre memoria
        // global, contadores de Rc ni fugas fuera del WidgetTree.
    }
}
