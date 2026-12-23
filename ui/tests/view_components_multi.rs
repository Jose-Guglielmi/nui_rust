//! Hot reload de componentes `view!` montados en varias instancias.
#![cfg(debug_assertions)]

use std::{cell::Cell, rc::Rc};

use engine::taffy::{LengthPercentage, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

struct Producto {
    nombre: String,
    compras: Cell<u32>,
}

impl Producto {
    fn new(nombre: &str) -> Rc<Self> {
        Rc::new(Self {
            nombre: nombre.to_owned(),
            compras: Cell::new(0),
        })
    }

    fn comprar(&self) {
        self.compras.set(self.compras.get() + 1);
    }
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn tarjeta(ui: &mut UiContext<'_>, p: &Rc<Producto>) {
    let _ = ui::view!(ui => Column {
        key: "card", padding: 12, background: "#1E2638", radius: 12,
        Text { key: "nombre", text: {p.nombre.clone()}, font_size: 18, color: "#F5F7FA" }
        Button { key: "comprar", text: "Comprar", on_click: action(p.comprar) }
    });
}

fn mount(tree: &mut WidgetTree, parent: WidgetId, scope: &Scope, product: &Rc<Producto>) {
    let mut ui = UiContext::new(tree, scope, parent).unwrap();
    tarjeta(&mut ui, product);
}

const IR_STYLE: &str = r##"Column { key="card" padding=24 background=#344455 radius=12 Text { key="nombre" text=expr("p.nombre.clone()") font_size=18 color=#F5F7FA } Button { key="comprar" text="Comprar" on_click=action(p.comprar) } }"##;
const IR_EXPR_CHANGED: &str = r##"Column { key="card" padding=24 background=#344455 radius=12 Text { key="nombre" text=expr("p.otro_nombre.clone()") font_size=18 color=#F5F7FA } Button { key="comprar" text="Comprar" on_click=action(p.comprar) } }"##;

fn assert_style(tree: &WidgetTree, cards: &[WidgetId]) {
    for card in cards {
        assert_eq!(
            tree.style(*card).padding.left,
            engine::taffy::LengthPercentage::length(24.0)
        );
        assert_eq!(
            tree.paint(*card),
            &Paint::Solid {
                color: ui::__view::srgb_rgba_from_hex(0x344455, 1.0)
            }
        );
    }
}

#[test]
fn dos_instancias_conservan_expr_y_reciben_el_mismo_apply_y_action() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let a = Producto::new("Alfa");
    let b = Producto::new("Beta");
    let scope_a = Scope::new();
    let scope_b = Scope::new();
    mount(&mut tree, parent, &scope_a, &a);
    mount(&mut tree, parent, &scope_b, &b);
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let cards = tree.children(parent).to_vec();
    assert_eq!(cards.len(), 2);
    assert_eq!(tree.children(cards[0]).len(), 2);
    assert!(
        matches!(tree.paint(tree.children(cards[0])[0]), Paint::Text { content, .. } if content == "Alfa")
    );
    assert!(
        matches!(tree.paint(tree.children(cards[1])[0]), Paint::Text { content, .. } if content == "Beta")
    );

    let report = ui::hot::apply(&mut tree, &view_id, IR_STYLE).unwrap();
    assert_eq!(report.changed_props, 4);
    assert_style(&tree, &cards);
    assert!(
        matches!(tree.paint(tree.children(cards[0])[0]), Paint::Text { content, .. } if content == "Alfa")
    );
    assert!(
        matches!(tree.paint(tree.children(cards[1])[0]), Paint::Text { content, .. } if content == "Beta")
    );

    let buttons = ui::hot::button_handles_for_test(&view_id, "comprar");
    assert_eq!(buttons.len(), 2);
    for button in buttons {
        button.borrow_mut().activate();
    }
    assert_eq!(a.compras.get(), 1);
    assert_eq!(b.compras.get(), 1);
}

#[test]
fn tres_instancias_creadas_en_un_for_de_rust_se_actualizan_todas() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let products = [
        Producto::new("Uno"),
        Producto::new("Dos"),
        Producto::new("Tres"),
    ];
    let scopes: Vec<_> = (0..3).map(|_| Scope::new()).collect();
    for (scope, product) in scopes.iter().zip(&products) {
        mount(&mut tree, parent, scope, product);
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let cards = tree.children(parent).to_vec();
    let report = ui::hot::apply(&mut tree, &view_id, IR_STYLE).unwrap();
    assert_eq!(report.changed_props, 6);
    assert_style(&tree, &cards);
}

#[test]
fn scope_desmontado_se_retira_y_no_impide_actualizar_las_instancias_vivas() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let products = [Producto::new("Uno"), Producto::new("Dos")];
    let mut scopes = [Scope::new(), Scope::new()];
    for (scope, product) in scopes.iter().zip(&products) {
        mount(&mut tree, parent, scope, product);
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    scopes[0].try_dismount(&mut tree).unwrap();
    let cards = tree.children(parent).to_vec();
    assert_eq!(cards.len(), 1);
    let report = ui::hot::apply(&mut tree, &view_id, IR_STYLE).unwrap();
    assert_eq!(report.changed_props, 2);
    assert_style(&tree, &cards);
}

#[test]
fn expresion_modificada_requiere_rebuild_sin_mutar_ninguna_instancia() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let products = [Producto::new("Uno"), Producto::new("Dos")];
    let scopes: Vec<_> = (0..2).map(|_| Scope::new()).collect();
    for (scope, product) in scopes.iter().zip(&products) {
        mount(&mut tree, parent, scope, product);
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let cards = tree.children(parent).to_vec();
    let before: Vec<_> = cards.iter().map(|id| tree.paint(*id).clone()).collect();
    assert!(matches!(
        ui::hot::apply(&mut tree, &view_id, IR_EXPR_CHANGED),
        Err(ui::hot::HotError::NeedsRebuild(_))
    ));
    assert_eq!(
        cards
            .iter()
            .map(|id| tree.paint(*id).clone())
            .collect::<Vec<_>>(),
        before
    );
    assert!(
        cards
            .iter()
            .all(|id| tree.style(*id).padding.left == LengthPercentage::length(12.0))
    );
}

#[test]
fn vista_sin_instancias_guarda_ir_y_la_aplica_al_remontar() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let product = Producto::new("Pendiente");
    let mut scope = Scope::new();
    mount(&mut tree, parent, &scope, &product);
    let view_id = ui::hot::last_registered_view_id().unwrap();
    scope.try_dismount(&mut tree).unwrap();
    let report = ui::hot::apply(&mut tree, &view_id, IR_STYLE).unwrap();
    assert_eq!(report, ui::hot::ApplyReport::default());
    let next_scope = Scope::new();
    mount(&mut tree, parent, &next_scope, &product);
    let card = tree.children(parent)[0];
    assert_style(&tree, &[card]);
    assert!(matches!(
        tree.paint(tree.children(card)[0]),
        Paint::Text { content, .. } if content == "Pendiente"
    ));
}

#[test]
fn expresiones_en_props_de_color_numero_checkbox_y_placeholder_compilan() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let scope = Scope::new();
    let tint = [0.2, 0.4, 0.6, 1.0];
    let width = 180.0;
    let label = String::from("Dinámica");
    let placeholder = String::from("Buscar");
    let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root", width: {width}, background: {tint},
        Text { key: "text", text: {label.clone()}, font_size: {width / 10.0}, color: {tint} }
        TextField { key: "field", placeholder: {placeholder.clone()}, width: {width}, color: {tint} }
        Checkbox { key: "check", label: {label.clone()}, checked: {true}, color: {tint} }
    });
    assert_eq!(tree.children(parent).len(), 1);
}
