//! Tests headless del ejemplo `canvas_editor`.
//!
//! No abren ventana ni GPU: construyen el MISMO escenario que el ejemplo
//! (`examples/support/canvas_editor_scenario.rs`), computan layout con
//! `compute_layout` y despachan eventos REALES del motor sobre el árbol:
//! `try_invoke_on_click` (click), `invoke_on_drag` (drag) y `route_key`
//! (teclado al widget enfocado). No hay helpers que simulen el modelo por
//! fuera del árbol salvo la lectura de estado para las aserciones.
//!
//! La cobertura de undo/redo usa los mismos despachos: valida snapshots sin
//! ids, recreación de widgets, z-order, identidad lógica de callbacks,
//! política durante drag y consumo/no-consumo de atajos. Las regresiones
//! profundas multielemento (borrado intermedio, ramas tras undo e identidad
//! generacional vieja/nueva) viven en el test dedicado
//! `canvas_editor_history.rs`; aquí se mantienen los casos básicos del
//! escenario.

#[path = "../examples/support/canvas_editor_scenario.rs"]
mod canvas_editor_scenario;

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::taffy::prelude::Size;
use engine::{DragInfo, DragPhase, Paint, WidgetId, WidgetTree, hit_test};

use canvas_editor_scenario::{CanvasEditor, VIEWPORT};

const TOL: f32 = 0.5;

fn click(tree: &mut WidgetTree, id: WidgetId) -> bool {
    tree.try_invoke_on_click(id)
}

fn key_info(key: EngineKey) -> KeyInfo {
    KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers::default(),
    }
}

fn shortcut_key(character: char, shift: bool, ctrl: bool, alt: bool, cmd: bool) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(character),
        text: Some(character),
        modifiers: KeyModifiers {
            shift,
            ctrl,
            alt,
            cmd,
        },
    }
}

fn undo_key() -> KeyInfo {
    shortcut_key('z', false, false, false, true)
}

fn redo_key() -> KeyInfo {
    shortcut_key('z', true, false, false, true)
}

fn drag_info(phase: DragPhase, total: [f32; 2]) -> DragInfo {
    DragInfo {
        phase,
        position: total,
        delta: total,
        total,
        modifiers: KeyModifiers::default(),
    }
}

fn text_label(tree: &WidgetTree, id: WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        other => panic!("se esperaba Paint::Text en {id:?}, llegó {other:?}"),
    }
}

fn radius(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.corner_radius(id)
        .unwrap_or_else(|| panic!("se esperaba un widget vivo en {id:?}"))
}

/// Centro absoluto del elemento, usando el layout ya computado del canvas y
/// la posición del modelo (coordenadas relativas al canvas).
fn absolute_center(tree: &WidgetTree, editor: &CanvasEditor, key: u64) -> [f32; 2] {
    let element = editor.element(key).expect("el elemento debe existir");
    let canvas = tree
        .layout(editor.canvas)
        .expect("el canvas debe tener layout");
    [
        canvas.location.x + element.pos[0] + element.size[0] * 0.5,
        canvas.location.y + element.pos[1] + element.size[1] * 0.5,
    ]
}

#[test]
fn crear_selecciona_enfoca_y_apila_z_last() {
    let mut editor = CanvasEditor::new();
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.selected_key(), None);
    assert!(editor.compute_layout(), "el primer layout debe correr");

    assert!(click(&mut editor.tree, editor.new_button));
    let first = editor.element(1).expect("el primer elemento usa key 1");
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(first.key));
    assert_eq!(editor.tree.focused(), Some(first.widget));
    assert_eq!(text_label(&editor.tree, editor.count_label), "Elementos: 1");
    assert_eq!(
        text_label(&editor.tree, editor.selection_label),
        "Selección: #1"
    );

    assert!(click(&mut editor.tree, editor.new_button));
    let second = editor.element(2).expect("el segundo elemento usa key 2");
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), Some(second.key));
    assert_eq!(editor.tree.focused(), Some(second.widget));

    let children = editor.tree.children(editor.canvas);
    assert_eq!(
        children.last().copied(),
        Some(second.widget),
        "el elemento nuevo se apila como último hijo (z más alto)"
    );
    assert!(children.contains(&first.widget));
    assert_eq!(children.len(), 2);

    assert!(
        editor.tree.needs_layout(VIEWPORT),
        "crear elementos debe dejar el layout sucio"
    );
    assert!(
        editor.compute_layout(),
        "crear elementos debe pedir re-layout"
    );
    let layout = editor
        .tree
        .layout(second.widget)
        .expect("el elemento nuevo tiene layout");
    assert!(layout.size.width > 0.0 && layout.size.height > 0.0);
    assert!(
        radius(&editor.tree, second.widget) > radius(&editor.tree, first.widget),
        "la selección debe usar la variante de paint con radio mayor"
    );
}

#[test]
fn click_elemento_selecciona_y_canvas_vacio_deselecciona() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let first = editor.element(1).expect("primer elemento");
    let second = editor.element(2).expect("segundo elemento");

    // Click real sobre el centro del primer elemento: hit-test + dispatch.
    let center = absolute_center(&editor.tree, &editor, first.key);
    let hit = hit_test(&editor.tree, [VIEWPORT.width, VIEWPORT.height], center);
    assert_eq!(
        hit,
        Some(first.widget),
        "el hit-test debe resolver el elemento"
    );
    assert!(click(
        &mut editor.tree,
        hit.expect("hit del primer elemento")
    ));
    assert_eq!(editor.selected_key(), Some(first.key));
    assert_eq!(editor.tree.focused(), Some(first.widget));

    let first_selected = editor.tree.paint(first.widget).clone();

    // Click sobre el segundo: la selección se mueve y el primero se repinta.
    let center = absolute_center(&editor.tree, &editor, second.key);
    let hit = hit_test(&editor.tree, [VIEWPORT.width, VIEWPORT.height], center);
    assert_eq!(hit, Some(second.widget));
    assert!(click(
        &mut editor.tree,
        hit.expect("hit del segundo elemento")
    ));
    assert_eq!(editor.selected_key(), Some(second.key));
    assert_eq!(editor.tree.focused(), Some(second.widget));
    assert_ne!(
        editor.tree.paint(first.widget),
        &first_selected,
        "el elemento que pierde la selección debe volver al paint normal"
    );

    // Hueco del canvas (esquina inferior derecha, lejos de los elementos).
    let canvas = editor
        .tree
        .layout(editor.canvas)
        .expect("el canvas tiene layout");
    let empty_point = [
        canvas.location.x + canvas.size.width - 8.0,
        canvas.location.y + canvas.size.height - 8.0,
    ];
    let hit = hit_test(&editor.tree, [VIEWPORT.width, VIEWPORT.height], empty_point);
    assert_eq!(hit, Some(editor.canvas), "el hueco pertenece al canvas");
    assert!(click(&mut editor.tree, hit.expect("hit del canvas vacío")));
    assert_eq!(editor.selected_key(), None);
    assert_eq!(
        editor.tree.focused(),
        Some(editor.canvas),
        "deseleccionar deja el foco en el canvas para poder deshacer"
    );
    assert_eq!(
        text_label(&editor.tree, editor.selection_label),
        "Selección: —"
    );
}

#[test]
fn drag_usa_total_acumulado_y_clampa_al_canvas() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let element = editor.element(1).expect("elemento creado");
    let base = element.pos;

    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Moved, [30.0, 20.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [base[0] + 30.0, base[1] + 20.0]
    );

    // `Moved` con total 70,50: la posición es base + 70,50, NO la suma de los
    // deltas de los Moved anteriores.
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Moved, [70.0, 50.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [base[0] + 70.0, base[1] + 50.0],
        "Moved no debe acumular totales"
    );

    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Ended, [100.0, 60.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [base[0] + 100.0, base[1] + 60.0]
    );

    assert!(
        editor.tree.needs_layout(VIEWPORT),
        "el drag confirmado debe invalidar el layout"
    );
    assert!(editor.compute_layout());
    let moved_layout = editor
        .tree
        .layout(element.widget)
        .expect("layout del elemento movido");
    assert!(
        (moved_layout.location.x - (base[0] + 100.0)).abs() <= TOL,
        "el layout debe reflejar la posición del modelo"
    );
    assert!(
        (moved_layout.location.y - (base[1] + 60.0)).abs() <= TOL,
        "el layout debe reflejar la posición del modelo"
    );

    // Clamp superior: no puede salir por la derecha/abajo del canvas.
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor.tree.invoke_on_drag(
        element.widget,
        &drag_info(DragPhase::Ended, [10_000.0, 10_000.0]),
    );
    let canvas = editor.canvas_size().expect("canvas con layout");
    let expected_max = [
        (canvas[0] - element.size[0]).max(0.0),
        (canvas[1] - element.size[1]).max(0.0),
    ];
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        expected_max,
        "el drag debe clampear a canvas - tamaño"
    );

    // Clamp inferior: nunca hay offsets negativos.
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor.tree.invoke_on_drag(
        element.widget,
        &drag_info(DragPhase::Ended, [-10_000.0, -10_000.0]),
    );
    assert_eq!(editor.element(1).expect("sigue vivo").pos, [0.0, 0.0]);
}

#[test]
fn canvas_menor_que_el_elemento_no_produce_offset_negativo() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));

    let element = editor.element(1).expect("elemento creado");
    let small_viewport = Size {
        width: 120.0,
        height: 100.0,
    };
    assert!(editor.compute_layout_with(small_viewport));

    let canvas = editor
        .tree
        .layout(editor.canvas)
        .expect("canvas con layout pequeño");
    assert!(
        canvas.size.width < element.size[0] && canvas.size.height < element.size[1],
        "el test necesita un canvas menor que el elemento: {canvas:?} vs {element:?}"
    );

    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Ended, [500.0, 500.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [0.0, 0.0],
        "max(canvas - tamaño, 0) no puede producir offsets negativos"
    );
}

#[test]
fn drag_cancelled_revierte_a_la_base_y_termina_el_gesto() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let element = editor.element(1).expect("elemento creado");
    let base = element.pos;

    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Moved, [200.0, 150.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [base[0] + 200.0, base[1] + 150.0]
    );

    editor.tree.invoke_on_drag(
        element.widget,
        &drag_info(DragPhase::Cancelled, [200.0, 150.0]),
    );
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        base,
        "Cancelled revierte a la base capturada en Started"
    );
    assert_eq!(editor.selected_key(), Some(element.key));
    assert_eq!(editor.tree.focused(), Some(element.widget));

    // La sesión terminó: un Moved posterior sin Started no mueve nada.
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Moved, [400.0, 300.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        base,
        "no debe quedar una sesión de drag viva tras Cancelled"
    );
}

#[test]
fn delete_por_teclado_elimina_modelo_arbol_y_foco() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let first = editor.element(1).expect("primer elemento");
    let second = editor.element(2).expect("segundo elemento");

    assert!(click(&mut editor.tree, first.widget));
    assert_eq!(editor.tree.focused(), Some(first.widget));

    let delete = key_info(EngineKey::Delete);
    assert!(
        route_key(&mut editor.tree, &delete),
        "Delete sobre el elemento enfocado se consume"
    );
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(
        editor.tree.focused(),
        Some(editor.canvas),
        "tras borrar, el foco queda en el canvas para deshacer de inmediato"
    );
    assert!(!editor.tree.contains(first.widget));
    assert!(editor.tree.contains(second.widget));
    assert_eq!(
        editor.tree.children(editor.canvas),
        &[second.widget],
        "el árbol conserva solo el elemento no borrado"
    );
    assert_eq!(text_label(&editor.tree, editor.count_label), "Elementos: 1");

    // Una tecla no atendida por el handler NO se consume ni borra.
    assert!(click(&mut editor.tree, second.widget));
    let enter = key_info(EngineKey::Enter);
    assert!(
        !route_key(&mut editor.tree, &enter),
        "las teclas que el handler no atiende deben devolver false"
    );
    assert_eq!(editor.element_count(), 1);

    // Delete sin selección es no-op, aunque el elemento tenga foco manual.
    assert!(click(&mut editor.tree, editor.canvas));
    assert_eq!(editor.selected_key(), None);
    editor.tree.set_focus(Some(second.widget));
    assert!(
        !route_key(&mut editor.tree, &delete),
        "Delete sin selección no debe consumirse"
    );
    assert_eq!(editor.element_count(), 1);
}

#[test]
fn boton_borrar_elimina_la_seleccion_y_sin_seleccion_es_noop() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let element = editor.element(1).expect("elemento creado");
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(
        editor.tree.focused(),
        Some(editor.canvas),
        "el borrado deja el foco en el canvas"
    );
    assert!(!editor.tree.contains(element.widget));
    assert!(editor.tree.children(editor.canvas).is_empty());
    assert_eq!(text_label(&editor.tree, editor.count_label), "Elementos: 0");
    assert_eq!(
        text_label(&editor.tree, editor.selection_label),
        "Selección: —"
    );

    // Segundo click sin selección: el handler corre, pero no borra nada.
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(
        editor.tree.focused(),
        Some(editor.canvas),
        "el segundo click sin selección no mueve el foco del canvas"
    );
}

#[test]
fn crear_tras_borrar_no_ejecuta_callbacks_del_elemento_viejo() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let old = editor.element(1).expect("elemento viejo");
    assert!(click(&mut editor.tree, editor.delete_button));
    assert!(!editor.tree.contains(old.widget));

    assert!(click(&mut editor.tree, editor.new_button));
    let new = editor
        .element(old.key + 1)
        .expect("la key monotónica no se reutiliza");
    assert_ne!(new.widget, old.widget, "slotmap no reutiliza el id");
    assert!(
        !editor.tree.contains(old.widget),
        "la generación vieja sigue muerta tras crear el reemplazo"
    );
    assert!(editor.compute_layout());
    let base = new.pos;

    // Callbacks viejos sobre el id muerto: el árbol los descarta sin tocar al
    // elemento nuevo (ni su modelo, ni su selección, ni su foco).
    assert!(!editor.tree.try_invoke_on_click(old.widget));
    editor
        .tree
        .invoke_on_drag(old.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(old.widget, &drag_info(DragPhase::Moved, [900.0, 900.0]));
    editor
        .tree
        .invoke_on_drag(old.widget, &drag_info(DragPhase::Ended, [900.0, 900.0]));
    assert!(
        !editor
            .tree
            .invoke_on_key(old.widget, &key_info(EngineKey::Delete))
    );

    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(new.key));
    assert_eq!(editor.tree.focused(), Some(new.widget));
    assert_eq!(
        editor.element(new.key).expect("el nuevo sigue vivo").pos,
        base,
        "ningún callback viejo debe mover al elemento nuevo"
    );
    assert_eq!(text_label(&editor.tree, editor.count_label), "Elementos: 1");
}

#[test]
fn undo_redo_crear_recrea_widget_con_misma_key_y_zorder() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));

    let first = editor.element(1).expect("primer elemento");
    let second = editor.element(2).expect("segundo elemento");
    assert_eq!(
        editor.tree.children(editor.canvas),
        &[first.widget, second.widget]
    );

    assert!(
        route_key(&mut editor.tree, &undo_key()),
        "Cmd+Z sobre el elemento enfocado se consume"
    );
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(first.key));
    assert!(!editor.tree.contains(second.widget));
    assert_eq!(editor.tree.children(editor.canvas), &[first.widget]);
    assert!(
        editor.tree.needs_layout(VIEWPORT),
        "deshacer una creación debe invalidar layout"
    );

    assert!(
        route_key(&mut editor.tree, &redo_key()),
        "Cmd+Shift+Z sobre el elemento restaurado se consume"
    );
    let restored = editor.element(second.key).expect("la key 2 se restaura");
    assert_ne!(
        restored.widget, second.widget,
        "el widget borrado no se reutiliza: se crea uno nuevo"
    );
    assert_eq!(restored.pos, second.pos);
    assert_eq!(restored.size, second.size);
    assert_eq!(restored.color, second.color);
    assert_eq!(editor.element_count(), 2);
    assert_eq!(editor.selected_key(), Some(second.key));
    assert_eq!(editor.tree.focused(), Some(restored.widget));
    assert_eq!(
        editor.tree.children(editor.canvas),
        &[first.widget, restored.widget],
        "el redo restaura el z-order exacto"
    );
    assert!(
        editor.tree.needs_layout(VIEWPORT),
        "rehacer una creación debe invalidar layout"
    );
    assert!(editor.compute_layout());

    // next_key NO rebobina: tras deshacer la key 2, la siguiente alta es 3.
    assert!(route_key(&mut editor.tree, &undo_key()));
    assert_eq!(editor.element_count(), 1);
    assert!(click(&mut editor.tree, editor.new_button));
    let third = editor.element(3).expect("la key monotónica continúa en 3");
    assert_eq!(
        editor.tree.children(editor.canvas),
        &[first.widget, third.widget]
    );
}

#[test]
fn drag_confirmado_es_una_entrada_undo_base_redo_final_y_undo_creacion() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let element = editor.element(1).expect("elemento creado");
    let base = element.pos;

    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Moved, [30.0, 20.0]));
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Moved, [70.0, 50.0]));
    editor
        .tree
        .invoke_on_drag(element.widget, &drag_info(DragPhase::Ended, [100.0, 60.0]));
    let final_pos = [base[0] + 100.0, base[1] + 60.0];
    assert_eq!(editor.element(1).expect("sigue vivo").pos, final_pos);

    assert!(
        route_key(&mut editor.tree, &undo_key()),
        "el undo usa una sola entrada para todo el gesto"
    );
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        base,
        "varios Moved + Ended no dejan posiciones intermedias en el historial"
    );
    assert_eq!(editor.element_count(), 1);

    assert!(route_key(&mut editor.tree, &redo_key()));
    assert_eq!(editor.element(1).expect("sigue vivo").pos, final_pos);
    assert_eq!(editor.element_count(), 1);

    // Paridad de pilas: undo+redo reinserta la entrada del Move en undo, así
    // que hace falta otro undo para volver a la base y un TERCERO para
    // consumir el alta previa.
    assert!(
        route_key(&mut editor.tree, &undo_key()),
        "el segundo undo deshace el movimiento repuesto por el redo"
    );
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        base,
        "el segundo undo vuelve a la base y mantiene el elemento"
    );
    assert_eq!(editor.element_count(), 1);

    assert!(
        route_key(&mut editor.tree, &undo_key()),
        "el tercer undo consume también el alta previa"
    );
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
}

#[test]
fn drag_cancelled_y_noop_preservan_el_redo() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    assert!(route_key(&mut editor.tree, &undo_key()));
    assert_eq!(editor.element_count(), 1);
    let first = editor.element(1).expect("el primero sigue vivo");
    let base = first.pos;

    // Cancelled revierte y NO invalida el redo disponible.
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Moved, [120.0, 80.0]));
    editor.tree.invoke_on_drag(
        first.widget,
        &drag_info(DragPhase::Cancelled, [120.0, 80.0]),
    );
    assert_eq!(editor.element(first.key).expect("sigue vivo").pos, base);
    assert!(
        route_key(&mut editor.tree, &redo_key()),
        "el redo sigue disponible tras Cancelled"
    );
    assert_eq!(editor.element_count(), 2);

    // Un Ended que vuelve a la base tampoco escribe ni invalida el redo.
    assert!(route_key(&mut editor.tree, &undo_key()));
    assert_eq!(editor.element_count(), 1);
    let first = editor.element(1).expect("el primero sigue vivo");
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Moved, [60.0, 40.0]));
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Ended, [0.0, 0.0]));
    assert_eq!(
        editor.element(first.key).expect("sigue vivo").pos,
        base,
        "un gesto que termina en la base no cambia la posición"
    );
    assert!(
        route_key(&mut editor.tree, &redo_key()),
        "un drag no-op no debe limpiar el redo"
    );
    assert_eq!(editor.element_count(), 2);
}

#[test]
fn atajos_cmd_ctrl_z_shift_funcionan_en_canvas_botones_y_elementos() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());

    // Blancos realmente enfocables vs decorativos.
    assert!(editor.tree.widget_data(editor.canvas).focusable());
    assert!(editor.tree.widget_data(editor.new_button).focusable());
    assert!(editor.tree.widget_data(editor.undo_button).focusable());
    assert!(editor.tree.widget_data(editor.redo_button).focusable());
    assert!(!editor.tree.widget_data(editor.root).focusable());
    assert!(!editor.tree.widget_data(editor.count_label).focusable());
    assert!(!editor.tree.widget_data(editor.selection_label).focusable());
    let button_label = editor.tree.children(editor.new_button)[0];
    assert!(!editor.tree.widget_data(button_label).focusable());

    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));

    // Elemento enfocado: Cmd+Z.
    assert!(route_key(
        &mut editor.tree,
        &shortcut_key('z', false, false, false, true)
    ));
    assert_eq!(editor.element_count(), 1);

    // Canvas enfocado: Ctrl+Shift+Z con 'Z' mayúscula.
    editor.tree.set_focus(Some(editor.canvas));
    assert!(route_key(
        &mut editor.tree,
        &shortcut_key('Z', true, true, false, false)
    ));
    assert_eq!(editor.element_count(), 2);

    // Botón Deshacer enfocado: Ctrl+Z.
    editor.tree.set_focus(Some(editor.undo_button));
    assert!(route_key(
        &mut editor.tree,
        &shortcut_key('z', false, true, false, false)
    ));
    assert_eq!(editor.element_count(), 1);

    // Botón Rehacer enfocado: Cmd+Shift+Z con 'Z'.
    editor.tree.set_focus(Some(editor.redo_button));
    assert!(route_key(
        &mut editor.tree,
        &shortcut_key('Z', true, false, false, true)
    ));
    assert_eq!(editor.element_count(), 2);

    // Plain z y combinaciones con Alt no se atienden ni se consumen.
    let before = editor.element_count();
    assert!(!route_key(
        &mut editor.tree,
        &shortcut_key('z', false, false, false, false)
    ));
    assert!(!route_key(
        &mut editor.tree,
        &shortcut_key('Z', false, false, false, false)
    ));
    assert!(!route_key(
        &mut editor.tree,
        &shortcut_key('z', false, false, true, true)
    ));
    assert!(!route_key(
        &mut editor.tree,
        &shortcut_key('Z', true, true, true, false)
    ));
    assert!(!route_key(
        &mut editor.tree,
        &shortcut_key('a', false, true, false, false)
    ));
    assert_eq!(editor.element_count(), before);
}

#[test]
fn delete_deja_foco_canvas_y_undo_restaura_la_seleccion() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    let old = editor.element(1).expect("elemento creado");

    assert!(route_key(&mut editor.tree, &key_info(EngineKey::Delete)));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert!(!editor.tree.contains(old.widget));

    assert!(
        route_key(&mut editor.tree, &undo_key()),
        "el canvas enfocado recibe Cmd+Z justo después del borrado"
    );
    let restored = editor.element(1).expect("el borrado se deshace");
    assert_ne!(restored.widget, old.widget);
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.selected_key(), Some(restored.key));
    assert_eq!(editor.tree.focused(), Some(restored.widget));
    assert_eq!(
        editor.tree.children(editor.canvas),
        &[restored.widget],
        "undo restaura modelo, árbol y foco de forma coherente"
    );
}

#[test]
fn historial_vacio_undo_redo_son_noop_y_se_consumen() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    editor.tree.set_focus(Some(editor.canvas));

    assert!(
        route_key(&mut editor.tree, &undo_key()),
        "Cmd+Z con historial vacío es una acción atendida"
    );
    assert!(
        route_key(&mut editor.tree, &redo_key()),
        "Cmd+Shift+Z con historial vacío es una acción atendida"
    );
    assert!(click(&mut editor.tree, editor.undo_button));
    assert!(click(&mut editor.tree, editor.redo_button));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.selected_key(), None);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert!(!editor.tree.needs_layout(VIEWPORT));
}

#[test]
fn crear_borrar_y_undo_durante_drag_revierten_sin_posiciones_parciales() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    let first = editor.element(1).expect("primer elemento");
    let base = first.pos;

    // Crear durante un drag: se revierte el gesto ANTES del alta.
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Moved, [80.0, 40.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [base[0] + 80.0, base[1] + 40.0]
    );
    assert!(click(&mut editor.tree, editor.new_button));
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.element(1).expect("el drag se revirtió").pos,
        base,
        "crear durante drag no guarda la posición parcial"
    );
    let second = editor.element(2).expect("segundo elemento");

    assert!(route_key(&mut editor.tree, &undo_key()));
    assert_eq!(editor.element_count(), 1);
    assert_eq!(editor.element(first.key).expect("sigue vivo").pos, base);
    assert!(!editor.tree.contains(second.widget));

    // Borrar durante un drag: cancela y revierte, luego borra.
    let first = editor.element(1).expect("sigue vivo");
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Moved, [200.0, 100.0]));
    assert!(click(&mut editor.tree, editor.delete_button));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert!(!editor.tree.contains(first.widget));

    assert!(route_key(&mut editor.tree, &undo_key()));
    let restored = editor.element(1).expect("el borrado se deshace");
    assert_eq!(
        restored.pos, base,
        "el undo restaura la base, no la posición parcial del drag"
    );
    assert_eq!(editor.selected_key(), Some(restored.key));
    assert_eq!(editor.tree.focused(), Some(restored.widget));

    // Undo durante un drag nuevo: primero revierte el gesto, después deshace
    // la creación. Un Ended tardío sobre el widget muerto no reescribe nada.
    editor
        .tree
        .invoke_on_drag(restored.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor.tree.invoke_on_drag(
        restored.widget,
        &drag_info(DragPhase::Moved, [300.0, 200.0]),
    );
    assert!(route_key(&mut editor.tree, &undo_key()));
    assert_eq!(editor.element_count(), 0);
    assert_eq!(editor.tree.focused(), Some(editor.canvas));
    assert!(!editor.tree.contains(restored.widget));
    editor.tree.invoke_on_drag(
        restored.widget,
        &drag_info(DragPhase::Ended, [999.0, 999.0]),
    );
    editor.tree.invoke_on_drag(
        restored.widget,
        &drag_info(DragPhase::Moved, [999.0, 999.0]),
    );
    assert_eq!(
        editor.element_count(),
        0,
        "el Ended tardío no resucita nada"
    );

    // El redo del undo-durante-drag restaura la base, no el movimiento.
    assert!(route_key(&mut editor.tree, &redo_key()));
    let redone = editor.element(1).expect("el redo restaura la creación");
    assert_eq!(redone.pos, base);
    assert_eq!(editor.element_count(), 1);
}

#[test]
fn redo_durante_drag_cancela_el_gesto_antes_de_aplicar() {
    let mut editor = CanvasEditor::new();
    assert!(editor.compute_layout());
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(click(&mut editor.tree, editor.new_button));
    assert!(editor.compute_layout());

    assert!(route_key(&mut editor.tree, &undo_key()));
    assert_eq!(editor.element_count(), 1);
    let first = editor.element(1).expect("primer elemento");
    let base = first.pos;

    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Started, [0.0, 0.0]));
    editor
        .tree
        .invoke_on_drag(first.widget, &drag_info(DragPhase::Moved, [150.0, 90.0]));
    assert_eq!(
        editor.element(1).expect("sigue vivo").pos,
        [base[0] + 150.0, base[1] + 90.0]
    );

    assert!(
        route_key(&mut editor.tree, &redo_key()),
        "el redo sobre el elemento enfocado se consume"
    );
    assert_eq!(editor.element_count(), 2);
    assert_eq!(
        editor.element(first.key).expect("se revierte").pos,
        base,
        "el redo durante drag no deja la posición transitoria"
    );
    let restored = editor.element(2).expect("el redo restaura la creación");
    assert_eq!(editor.selected_key(), Some(restored.key));
    assert_eq!(editor.tree.focused(), Some(restored.widget));
}
