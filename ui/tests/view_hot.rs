//! Tanda 2a del hot reload de `view!`: aplicar una IR nueva sobre una vista
//! montada conservando los nodos por `key`.
//!
//! Cada test monta la vista inicial con la macro (que la registra en
//! `ui::hot`), aplica una IR textual nueva y compara el árbol resultante con el
//! de montar directamente la misma vista con la macro en un árbol limpio. Los
//! chequeos funcionales (bind reactivo, action tras reordenar, botón agregado)
//! completan la reconciliación estructural.
#![cfg(debug_assertions)]

use std::cell::Cell;
use std::rc::Rc;

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

struct Modelo {
    mensaje: Signal<String>,
    activaciones: Cell<u32>,
}

impl Modelo {
    fn new(mensaje: &str) -> Self {
        Self {
            mensaje: Signal::new(mensaje.to_string()),
            activaciones: Cell::new(0),
        }
    }

    fn saludar(&self) {
        self.activaciones.set(self.activaciones.get() + 1);
        self.mensaje.set("¡Hola desde la acción!".to_string());
    }
}

fn raiz(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn texto(tree: &WidgetTree, id: WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        other => panic!("el nodo {id:?} no es texto: {other:?}"),
    }
}

fn instantanea(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
    out.push(format!(
        "paint={:?};style={:?};radius={:?}",
        tree.paint(id),
        tree.style(id),
        tree.corner_radius(id),
    ));
    for &child in tree.children(id) {
        instantanea(tree, child, out);
    }
}

fn capturar(tree: &WidgetTree, root: WidgetId) -> Vec<String> {
    let mut snapshot = Vec::new();
    instantanea(tree, root, &mut snapshot);
    snapshot
}

// --- IR textual equivalente a cada variante ---------------------------------

const IR_V1: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } }"#;

const IR_TEXTO: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text="Hola cambiado" font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } }"#;

const IR_ESTILOS: &str = r#"Column { key="tarjeta" padding=12 gap=4 background=#101820 radius=6 Text { key="saludo" text=bind(modelo.mensaje) font_size=18 color=#FF0000 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } }"#;

const IR_LABEL: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Enviar" on_click=action(modelo.saludar) } }"#;

const IR_AGREGAR: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Text { key="extra" text="Extra" } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } }"#;

const IR_QUITAR: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } }"#;

const IR_REORDENAR: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } }"#;

const IR_ADD_BUTTON: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } Button { key="extra_btn" text="Extra" on_click=action(modelo.saludar) } }"#;
const IR_ADD_BUTTON_RENAMED: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } Button { key="extra_btn" text="Agregado actualizado" on_click=action(modelo.saludar) } }"#;

const IR_BIND_PADDING: &str = r#"Column { key="tarjeta" padding=24 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } }"#;

const IR_ACTION_DESCONOCIDA: &str = r#"Column { key="tarjeta" padding=20 gap=8 background=#1E2638 radius=16 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.otra) } }"#;

const IR_INVALIDA: &str = r#"Column { key="tarjeta" padding=20"#;
const IR_SIN_FONDO_NI_RADIO: &str = r#"Column { key="tarjeta" padding=20 gap=8 Text { key="saludo" text=bind(modelo.mensaje) font_size=16 color=#E8E8F0 } Button { key="saludar" text="Saludar" on_click=action(modelo.saludar) } }"#;
const IR_SIN_TEXTO: &str = r#"Column { key="tarjeta" padding=20 gap=8 Text { key="saludo" } }"#;

/// Monta la vista inicial con la macro y devuelve su id de registro.
fn montar_v1(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, modelo: Rc<Modelo>) -> String {
    {
        let mut ui = UiContext::new(tree, scope, root).expect("contexto válido");
        let _vista = ui::view!(ui => Column {
            key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
            Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
            Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
        });
    }
    ui::hot::last_registered_view_id().expect("la vista quedó registrada")
}

/// Variante de la vista inicial montada directamente con la macro (referencia).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variante {
    Texto,
    Estilos,
    Label,
    Agregar,
    Quitar,
    Reordenar,
    AgregarBoton,
}

fn montar_variante(
    tree: &mut WidgetTree,
    root: WidgetId,
    scope: &Scope,
    modelo: Rc<Modelo>,
    variante: Variante,
) {
    let mut ui = UiContext::new(tree, scope, root).expect("contexto válido");
    match variante {
        Variante::Texto => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
                Text { key: "saludo", text: "Hola cambiado", font_size: 16, color: "#E8E8F0" }
                Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
            });
        }
        Variante::Estilos => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 12, gap: 4, background: "#101820", radius: 6,
                Text { key: "saludo", text: bind(modelo.mensaje), font_size: 18, color: "#FF0000" }
                Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
            });
        }
        Variante::Label => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
                Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
                Button { key: "saludar", text: "Enviar", on_click: action(modelo.saludar) }
            });
        }
        Variante::Agregar => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
                Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
                Text { key: "extra", text: "Extra" }
                Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
            });
        }
        Variante::Quitar => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
                Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
            });
        }
        Variante::Reordenar => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
                Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
                Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
            });
        }
        Variante::AgregarBoton => {
            let _ = ui::view!(ui => Column {
                key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
                Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
                Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
                Button { key: "extra_btn", text: "Extra", on_click: action(modelo.saludar) }
            });
        }
    }
}

fn arbol_inicial(modelo: &Rc<Modelo>) -> (WidgetTree, WidgetId, Scope, String) {
    let mut tree = WidgetTree::new();
    let root = raiz(&mut tree);
    let scope = Scope::new();
    let id = montar_v1(&mut tree, root, &scope, Rc::clone(modelo));
    (tree, root, scope, id)
}

fn comparar_con_referencia(
    tree: &WidgetTree,
    root: WidgetId,
    modelo: &Rc<Modelo>,
    variante: Variante,
) {
    let mut reference = WidgetTree::new();
    let reference_root = raiz(&mut reference);
    let reference_scope = Scope::new();
    montar_variante(
        &mut reference,
        reference_root,
        &reference_scope,
        Rc::clone(modelo),
        variante,
    );
    let actual = capturar(tree, root);
    let esperado = capturar(&reference, reference_root);
    if actual != esperado {
        let indice = actual
            .iter()
            .zip(&esperado)
            .position(|(izq, der)| izq != der)
            .unwrap_or(actual.len().min(esperado.len()));
        panic!(
            "árbol distinto en nodo {indice}; actual={:?}; esperado={:?}",
            actual.get(indice),
            esperado.get(indice)
        );
    }
    assert_eq!(tree.len(), reference.len());
}

// --- Tests ------------------------------------------------------------------

#[test]
fn cambiar_texto_literal() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_TEXTO).expect("IR aplicable");
    assert_eq!(report.changed_props, 1);
    assert_eq!(report.added, 0);
    assert_eq!(report.removed, 0);
    assert_eq!(report.reordered, 0);

    let column = tree.children(root)[0];
    let saludo = tree.children(column)[0];
    assert_eq!(texto(&tree, saludo), "Hola cambiado");
    comparar_con_referencia(&tree, root, &modelo, Variante::Texto);
}

#[test]
fn cambiar_color_padding_radius_y_fuente() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_ESTILOS).expect("IR aplicable");
    assert_eq!(report.changed_props, 6);
    assert!(!report.is_noop());

    comparar_con_referencia(&tree, root, &modelo, Variante::Estilos);
}

#[test]
fn quitar_fondo_y_radio_restaura_los_defaults() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    ui::hot::apply(&mut tree, &id, IR_SIN_FONDO_NI_RADIO).expect("IR aplicable");

    let column = tree.children(root)[0];
    assert_eq!(tree.corner_radius(column), Some(0.0));
    assert_eq!(tree.paint(column), &Paint::None);
}

#[test]
fn cambiar_label_del_boton() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_LABEL).expect("IR aplicable");
    assert_eq!(report.changed_props, 1);

    let column = tree.children(root)[0];
    let button = tree.children(column)[1];
    let label = tree.children(button)[0];
    assert_eq!(texto(&tree, label), "Enviar");
    comparar_con_referencia(&tree, root, &modelo, Variante::Label);
}

#[test]
fn label_hot_reload_sobrevive_a_hover_press_y_activacion() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);
    ui::hot::apply(&mut tree, &id, IR_LABEL).expect("IR aplicable");
    let handle = ui::hot::button_handle_for_test(&id, "saludar").expect("handle registrado");
    let button_id = handle.borrow().id();
    let label_id = tree.children(button_id)[0];

    handle.borrow_mut().set_hover(&mut tree, true);
    assert_eq!(texto(&tree, label_id), "Enviar");
    handle.borrow_mut().set_pressed(&mut tree, true);
    assert_eq!(texto(&tree, label_id), "Enviar");
    handle.borrow_mut().activate();
    assert_eq!(texto(&tree, label_id), "Enviar");
    assert_eq!(modelo.activaciones.get(), 1);
    assert_eq!(tree.children(root)[0], tree.parent(button_id).unwrap());
}

#[test]
fn label_de_boton_agregado_en_caliente_sobrevive_a_hover_press_y_activacion() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, _root, _scope, id) = arbol_inicial(&modelo);
    ui::hot::apply(&mut tree, &id, IR_ADD_BUTTON).expect("botón agregado");
    ui::hot::apply(&mut tree, &id, IR_ADD_BUTTON_RENAMED).expect("label actualizado");
    let handle = ui::hot::button_handle_for_test(&id, "extra_btn").expect("handle agregado");
    let button_id = handle.borrow().id();
    let label_id = tree.children(button_id)[0];

    handle.borrow_mut().set_hover(&mut tree, true);
    assert_eq!(texto(&tree, label_id), "Agregado actualizado");
    handle.borrow_mut().set_pressed(&mut tree, true);
    assert_eq!(texto(&tree, label_id), "Agregado actualizado");
    handle.borrow_mut().activate();
    assert_eq!(texto(&tree, label_id), "Agregado actualizado");
    assert_eq!(modelo.activaciones.get(), 1);
}

#[test]
fn agregar_texto_en_medio() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_AGREGAR).expect("IR aplicable");
    assert_eq!(report.added, 1);
    assert_eq!(report.changed_props, 0);

    let column = tree.children(root)[0];
    assert_eq!(tree.children(column).len(), 3);
    assert_eq!(texto(&tree, tree.children(column)[1]), "Extra");
    comparar_con_referencia(&tree, root, &modelo, Variante::Agregar);
}

#[test]
fn quitar_un_nodo() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_QUITAR).expect("IR aplicable");
    assert_eq!(report.removed, 1);

    let column = tree.children(root)[0];
    assert_eq!(tree.children(column).len(), 1);
    comparar_con_referencia(&tree, root, &modelo, Variante::Quitar);
}

#[test]
fn reordenar_hijos() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_REORDENAR).expect("IR aplicable");
    assert_eq!(report.reordered, 1);

    let column = tree.children(root)[0];
    let first = tree.children(column)[0];
    assert_eq!(
        texto(&tree, tree.children(first)[0]),
        "Saludar",
        "el botón queda primero"
    );
    comparar_con_referencia(&tree, root, &modelo, Variante::Reordenar);
}

#[test]
fn el_bind_conserva_su_valor_y_sigue_reactivo() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    ui::hot::apply(&mut tree, &id, IR_BIND_PADDING).expect("IR aplicable");

    let column = tree.children(root)[0];
    let saludo = tree.children(column)[0];
    assert_eq!(texto(&tree, saludo), "Hola");

    modelo.mensaje.set("Actualizado".to_string());
    let runtime = StateRuntime::new();
    assert!(drain_ui(&runtime, &mut tree), "hubo entrega y binding");
    assert_eq!(texto(&tree, saludo), "Actualizado");
}

#[test]
fn la_action_sigue_funcionando_tras_reordenar() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    ui::hot::apply(&mut tree, &id, IR_REORDENAR).expect("IR aplicable");

    let column = tree.children(root)[0];
    let button = tree.children(column)[0];
    assert!(tree.try_invoke_on_click(button));
    assert_eq!(modelo.activaciones.get(), 1);
}

#[test]
fn un_boton_agregado_con_action_registrada_funciona() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let report = ui::hot::apply(&mut tree, &id, IR_ADD_BUTTON).expect("IR aplicable");
    assert_eq!(report.added, 1);

    let column = tree.children(root)[0];
    let extra = tree.children(column)[2];
    comparar_con_referencia(&tree, root, &modelo, Variante::AgregarBoton);
    assert!(tree.try_invoke_on_click(extra));
    assert_eq!(modelo.activaciones.get(), 1);
}

#[test]
fn action_no_registrada_pide_rebuild_sin_mutar() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);
    let antes = capturar(&tree, root);
    let len_antes = tree.len();

    let error =
        ui::hot::apply(&mut tree, &id, IR_ACTION_DESCONOCIDA).expect_err("action no registrada");
    assert!(matches!(error, ui::hot::HotError::NeedsRebuild(_)));
    assert_eq!(tree.len(), len_antes, "no se creó ni quitó ningún nodo");
    assert_eq!(capturar(&tree, root), antes, "el árbol no cambió");
}

#[test]
fn ir_invalida_pide_rebuild_sin_mutar() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);
    let antes = capturar(&tree, root);
    let len_antes = tree.len();

    let error = ui::hot::apply(&mut tree, &id, IR_INVALIDA).expect_err("IR inválida");
    assert!(matches!(error, ui::hot::HotError::NeedsRebuild(_)));
    assert_eq!(tree.len(), len_antes);
    assert_eq!(capturar(&tree, root), antes);
}

#[test]
fn texto_requerido_se_valida_antes_de_mutar() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);
    let antes = capturar(&tree, root);
    let len_antes = tree.len();

    let error =
        ui::hot::apply(&mut tree, &id, IR_SIN_TEXTO).expect_err("falta text en el nodo Text");

    assert!(matches!(error, ui::hot::HotError::NeedsRebuild(_)));
    assert_eq!(tree.len(), len_antes);
    assert_eq!(capturar(&tree, root), antes);
}

#[test]
fn aplicar_la_misma_ir_es_idempotente() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let (mut tree, root, _scope, id) = arbol_inicial(&modelo);

    let primero = ui::hot::apply(&mut tree, &id, IR_V1).expect("IR vigente");
    assert!(
        primero.is_noop(),
        "la IR vigente no produce cambios: {primero:?}"
    );

    let segundo = ui::hot::apply(&mut tree, &id, IR_V1).expect("IR vigente");
    assert!(
        segundo.is_noop(),
        "repetir la misma IR tampoco: {segundo:?}"
    );

    let column = tree.children(root)[0];
    assert_eq!(tree.children(column).len(), 2);
}

const IR_BUTTONS_STYLE: &str = r##"Column { key="multi_root" Button { key="first" text="Uno" on_click=action(modelo.saludar) background=#123456 color=#ABCDEF radius=5 font_size=18 } Button { key="second" text="Dos" on_click=action(modelo.saludar) background=#654321 color=#FEDCBA radius=7 font_size=20 } }"##;
const IR_BUTTONS_THEME: &str = r#"Column { key="multi_root" Button { key="first" text="Uno" on_click=action(modelo.saludar) } Button { key="second" text="Dos" on_click=action(modelo.saludar) } }"#;

fn montar_botones_para_estilos(
    tree: &mut WidgetTree,
    root: WidgetId,
    scope: &Scope,
    modelo: &Rc<Modelo>,
) {
    let mut ui = UiContext::new(tree, scope, root).expect("contexto válido");
    let _ = ui::view!(ui => Column {
        key: "multi_root",
        Button { key: "first", text: "Uno", on_click: action(modelo.saludar) }
        Button { key: "second", text: "Dos", on_click: action(modelo.saludar) }
    });
}

#[test]
fn hot_button_styles_update_multiple_handles_and_removal_restores_theme() {
    let modelo = Rc::new(Modelo::new("Hola"));
    let mut tree = WidgetTree::new();
    let root = raiz(&mut tree);
    let mut scope = Scope::new();
    montar_botones_para_estilos(&mut tree, root, &scope, &modelo);
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let handles = ui::hot::button_handles_for_test(&view_id, "first");
    assert_eq!(handles.len(), 1);
    let first = handles[0].borrow().id();
    let second = ui::hot::button_handles_for_test(&view_id, "second")[0]
        .borrow()
        .id();
    let first_theme = tree.paint(first).clone();
    let second_theme = tree.paint(second).clone();
    let first_label = tree.children(first)[0];
    let first_label_theme = tree.paint(first_label).clone();

    ui::hot::apply(&mut tree, &view_id, IR_BUTTONS_STYLE).expect("estilos aplicados");
    assert_eq!(tree.children(root)[0], tree.parent(first).unwrap());
    assert_eq!(tree.children(root)[0], tree.parent(second).unwrap());
    assert_eq!(tree.corner_radius(first), Some(5.0));
    assert_eq!(tree.corner_radius(second), Some(7.0));
    assert!(
        matches!(tree.paint(first), Paint::Solid { color } if *color == engine::color::srgb_rgba_from_hex(0x12_34_56, 1.0))
    );
    assert!(
        matches!(tree.paint(second), Paint::Solid { color } if *color == engine::color::srgb_rgba_from_hex(0x65_43_21, 1.0))
    );
    assert!(matches!(
        tree.paint(tree.children(first)[0]),
        Paint::Text {
            font_size: 18.0,
            ..
        }
    ));
    assert!(matches!(
        tree.paint(tree.children(second)[0]),
        Paint::Text {
            font_size: 20.0,
            ..
        }
    ));
    assert!(
        matches!(tree.paint(first_label), Paint::Text { color, .. } if *color == engine::color::srgb_rgba_from_hex(0xAB_CD_EF, 1.0))
    );
    handles[0].borrow_mut().set_hover(&mut tree, true);
    assert_ne!(
        tree.paint(first),
        &Paint::Solid {
            color: engine::color::srgb_rgba_from_hex(0x12_34_56, 1.0)
        }
    );
    handles[0].borrow_mut().set_hover(&mut tree, false);
    assert!(
        matches!(tree.paint(first), Paint::Solid { color } if *color == engine::color::srgb_rgba_from_hex(0x12_34_56, 1.0))
    );
    assert!(tree.try_invoke_on_click(first));
    assert_eq!(modelo.activaciones.get(), 1);

    ui::hot::apply(&mut tree, &view_id, IR_BUTTONS_THEME).expect("quitar overrides");
    assert_eq!(tree.paint(first), &first_theme);
    assert_eq!(tree.paint(second), &second_theme);
    assert_eq!(tree.paint(first_label), &first_label_theme);
    assert_eq!(tree.corner_radius(first), Some(8.0));
    assert_eq!(tree.corner_radius(second), Some(8.0));
    scope.dismount(&mut tree);
}
