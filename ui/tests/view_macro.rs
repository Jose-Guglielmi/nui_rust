//! Tanda 1 de `view!`: la macro monta el MISMO árbol que el código a mano.
//!
//! La vista de referencia combina un `Column` con estilos, un `Text` con
//! `bind(señal)` y un `Button` con `action`. El test compara una instantánea
//! estructural (paint, estilo y radio por nodo, en orden) de ambos montajes y
//! comprueba el circuito click → acción → señal → `drain_ui` → texto.

use std::cell::Cell;
use std::rc::Rc;

use engine::color::srgb_rgba_from_hex;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::controls::button::{ButtonProps, mount_button};
use ui::theme::Variant;
use ui::{ContextStore, Scope, UiContext};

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

fn montar_con_macro(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, modelo: Rc<Modelo>) {
    let mut ui = UiContext::new(tree, scope, root).expect("contexto válido");
    let _vista = ui::view!(ui => Column {
        key: "tarjeta", padding: 20, gap: 8, background: "#1E2638", radius: 16,
        Text { key: "saludo", text: bind(modelo.mensaje), font_size: 16, color: "#E8E8F0" }
        Button { key: "saludar", text: "Saludar", on_click: action(modelo.saludar) }
    });
}

fn montar_a_mano(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, modelo: Rc<Modelo>) {
    let mut ui = UiContext::new(tree, scope, root).expect("contexto válido");
    let _ = ui
        .column()
        .padding(20.0)
        .gap(8.0)
        .background(srgb_rgba_from_hex(0x1E_26_38, 1.0))
        .radius(16.0)
        .children(|ui| {
            let senal = &modelo.mensaje;
            let texto_handle = ui
                .text(senal.get())
                .font_size(16.0)
                .color(srgb_rgba_from_hex(0xE8_E8_F0, 1.0))
                .mount();
            let _ = engine::state::binding::bind_text(ui.tree_mut(), texto_handle.id(), senal);

            let destino = modelo.clone();
            let store = ContextStore::new();
            let scope = ui.scope().clone();
            let parent = Some(ui.parent());
            let _ = mount_button(
                ui.tree_mut(),
                &scope,
                &store,
                parent,
                ButtonProps {
                    label: "Saludar".to_string(),
                    variant: Variant::Neutral,
                    disabled: false,
                    on_activate: Some(Box::new(move || destino.saludar())),
                },
            );
        });
}

#[test]
fn view_macro_monta_el_mismo_arbol_que_a_mano() {
    let modelo = Rc::new(Modelo::new("Hola"));

    let mut macro_tree = WidgetTree::new();
    let macro_root = raiz(&mut macro_tree);
    let macro_scope = Scope::new();
    montar_con_macro(
        &mut macro_tree,
        macro_root,
        &macro_scope,
        Rc::clone(&modelo),
    );

    let mut manual_tree = WidgetTree::new();
    let manual_root = raiz(&mut manual_tree);
    let manual_scope = Scope::new();
    montar_a_mano(
        &mut manual_tree,
        manual_root,
        &manual_scope,
        Rc::clone(&modelo),
    );

    let mut macro_snapshot = Vec::new();
    instantanea(&macro_tree, macro_root, &mut macro_snapshot);
    let mut manual_snapshot = Vec::new();
    instantanea(&manual_tree, manual_root, &mut manual_snapshot);
    assert_eq!(macro_snapshot, manual_snapshot);
    assert_eq!(macro_tree.len(), manual_tree.len());
}

#[test]
fn expresiones_rust_se_evalúan_por_montaje() {
    let mut tree = WidgetTree::new();
    let root = raiz(&mut tree);
    let scope = Scope::new();
    let nombres = ["Alfa", "Beta"];
    for nombre in nombres {
        let mut ui = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let _ = ui::view!(ui => Column {
            key: "card", padding: {12.0},
            Text { key: "nombre", text: {nombre.to_string()} }
        });
    }
    let cards = tree.children(root);
    assert_eq!(cards.len(), 2);
    for (card, expected) in cards.iter().zip(nombres) {
        let text_id = tree.children(*card)[0];
        assert_eq!(texto(&tree, text_id), expected);
    }
}

#[test]
fn button_admite_estilos_literales_y_expresiones_al_montar() {
    let mut tree = WidgetTree::new();
    let root = raiz(&mut tree);
    let mut scope = Scope::new();
    let color = [0.2, 0.3, 0.4, 1.0];
    let radio = 5.0_f32;
    let fuente = 19.0_f32;
    {
        let mut context = UiContext::new(&mut tree, &scope, root).unwrap();
        let ui = &mut context;
        let _ = ui::view!(ui => Button {
            key: "styled_button",
            text: "Styled",
            background: "#112233AA",
            color: { color },
            radius: { radio },
            font_size: { fuente },
        });
    }
    let button = tree.children(root)[0];
    let label = tree.children(button)[0];
    assert_eq!(tree.corner_radius(button), Some(5.0));
    assert_eq!(
        tree.paint(button),
        &Paint::Solid {
            color: srgb_rgba_from_hex(0x11_22_33, 0xAA as f32 / 255.0)
        }
    );
    assert!(matches!(
        tree.paint(label),
        Paint::Text { color: actual, font_size, .. }
            if *actual == color && *font_size == fuente
    ));
    scope.dismount(&mut tree);
}

#[test]
fn click_ejecuta_action_y_el_bind_refresca_el_texto() {
    let mut tree = WidgetTree::new();
    let root = raiz(&mut tree);
    let scope = Scope::new();
    let modelo = Rc::new(Modelo::new("Hola"));
    montar_con_macro(&mut tree, root, &scope, Rc::clone(&modelo));

    let column = tree.children(root)[0];
    let text = tree.children(column)[0];
    let button = tree.children(column)[1];
    assert_eq!(texto(&tree, text), "Hola");

    assert!(
        tree.try_invoke_on_click(button),
        "el botón debe tener la ruta de activación por click"
    );
    assert_eq!(modelo.activaciones.get(), 1, "la acción se ejecutó");
    assert_eq!(
        texto(&tree, text),
        "Hola",
        "la entrega de la señal sigue diferida al drenaje"
    );

    let runtime = StateRuntime::new();
    assert!(drain_ui(&runtime, &mut tree), "hubo entrega y binding");
    assert_eq!(texto(&tree, text), "¡Hola desde la acción!");
    assert_eq!(tree.children(root)[0], column, "no se remontó el árbol");
}

#[test]
fn view_macro_usa_ui_por_defecto() {
    let mut tree = WidgetTree::new();
    let root = raiz(&mut tree);
    let scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let _vista = ui::view!(Row {
            key: "fila", gap: 4,
            Text { key: "a", text: "A" }
        });
    }

    let row = tree.children(root)[0];
    let child = tree.children(row)[0];
    assert_eq!(tree.paint(row), &Paint::None);
    assert_eq!(texto(&tree, child), "A");
}
