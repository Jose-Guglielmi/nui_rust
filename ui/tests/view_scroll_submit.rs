//! Pruebas de eventos de envío y scrollers declarativos.
#![cfg(debug_assertions)]

use engine::{
    keyboard::{EngineKey, KeyInfo, KeyModifiers},
    state::Signal,
    taffy::Style,
    tree::{Paint, WidgetId, WidgetTree},
};
use std::{cell::Cell, rc::Rc};
use ui::{Scope, UiContext};
fn host(t: &mut WidgetTree) -> WidgetId {
    t.create_widget(None, Style::default(), Paint::None)
}
fn enter(t: &mut WidgetTree, id: WidgetId) {
    let k = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(t.invoke_on_key(id, &k));
}
struct Model {
    submitted: Cell<u32>,
}
impl Model {
    fn enviar(&self) {
        self.submitted.set(self.submitted.get() + 1);
    }
}

#[test]
fn textfield_submit_dispara_action_y_conserva_texto_vigente_en_signal() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    let model = Rc::new(Model {
        submitted: Cell::new(0),
    });
    let text = Signal::new(String::new());
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => TextField { key:"field", text:bind(text), on_submit:action(model.enviar) });
    }
    let id = ui::hot::last_registered_view_id().unwrap();
    let ui::hot::EditorHandle::TextField(handle) =
        ui::hot::editor_handle_for_test(&id, "field").unwrap()
    else {
        panic!()
    };
    handle.borrow_mut().set_value(&mut tree, "vigente");
    let updated=ui_view::parse_view(r##"TextField { key: "field", text: bind(text), on_submit: action(model.enviar), background: "#112233" }"##.parse().unwrap()).unwrap();
    ui::hot::apply(&mut tree, &id, &ui_view::encode(&updated)).unwrap();
    enter(&mut tree, handle.borrow().id());
    assert_eq!(model.submitted.get(), 1);
    assert_eq!(text.get(), "vigente");
    scope.dismount(&mut tree);
}

#[test]
fn scroll_view_mounts_with_vertical_overflow_and_preserves_offset_on_hot_style() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    let _ = Signal::new((0..100).collect::<Vec<u32>>());
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Scroll { key:"scroll", height:200, direction:"vertical",
            Text { key:"row0", text:"0", height:20 }
            Text { key:"row1", text:"1", height:20 }
            Text { key:"row2", text:"2", height:20 }
            Text { key:"row3", text:"3", height:20 }
            Text { key:"row4", text:"4", height:20 }
            Text { key:"row5", text:"5", height:20 }
            Text { key:"row6", text:"6", height:20 }
            Text { key:"row7", text:"7", height:20 }
            Text { key:"row8", text:"8", height:20 }
            Text { key:"row9", text:"9", height:20 }
            Text { key:"row10", text:"10", height:20 }
            Text { key:"row11", text:"11", height:20 }
            Text { key:"row12", text:"12", height:20 }
            Text { key:"row13", text:"13", height:20 }
            Text { key:"row14", text:"14", height:20 }
            Text { key:"row15", text:"15", height:20 }
            Text { key:"row16", text:"16", height:20 }
            Text { key:"row17", text:"17", height:20 }
            Text { key:"row18", text:"18", height:20 }
            Text { key:"row19", text:"19", height:20 }
            Text { key:"row20", text:"20", height:20 }
            Text { key:"row21", text:"21", height:20 }
            Text { key:"row22", text:"22", height:20 }
            Text { key:"row23", text:"23", height:20 }
            Text { key:"row24", text:"24", height:20 }
            Text { key:"row25", text:"25", height:20 }
            Text { key:"row26", text:"26", height:20 }
            Text { key:"row27", text:"27", height:20 }
            Text { key:"row28", text:"28", height:20 }
            Text { key:"row29", text:"29", height:20 }
            Text { key:"row30", text:"30", height:20 }
            Text { key:"row31", text:"31", height:20 }
            Text { key:"row32", text:"32", height:20 }
            Text { key:"row33", text:"33", height:20 }
            Text { key:"row34", text:"34", height:20 }
            Text { key:"row35", text:"35", height:20 }
            Text { key:"row36", text:"36", height:20 }
            Text { key:"row37", text:"37", height:20 }
            Text { key:"row38", text:"38", height:20 }
            Text { key:"row39", text:"39", height:20 }
            Text { key:"row40", text:"40", height:20 }
            Text { key:"row41", text:"41", height:20 }
            Text { key:"row42", text:"42", height:20 }
            Text { key:"row43", text:"43", height:20 }
            Text { key:"row44", text:"44", height:20 }
            Text { key:"row45", text:"45", height:20 }
            Text { key:"row46", text:"46", height:20 }
            Text { key:"row47", text:"47", height:20 }
            Text { key:"row48", text:"48", height:20 }
            Text { key:"row49", text:"49", height:20 }
            Text { key:"row50", text:"50", height:20 }
            Text { key:"row51", text:"51", height:20 }
            Text { key:"row52", text:"52", height:20 }
            Text { key:"row53", text:"53", height:20 }
            Text { key:"row54", text:"54", height:20 }
            Text { key:"row55", text:"55", height:20 }
            Text { key:"row56", text:"56", height:20 }
            Text { key:"row57", text:"57", height:20 }
            Text { key:"row58", text:"58", height:20 }
            Text { key:"row59", text:"59", height:20 }
            Text { key:"row60", text:"60", height:20 }
            Text { key:"row61", text:"61", height:20 }
            Text { key:"row62", text:"62", height:20 }
            Text { key:"row63", text:"63", height:20 }
            Text { key:"row64", text:"64", height:20 }
            Text { key:"row65", text:"65", height:20 }
            Text { key:"row66", text:"66", height:20 }
            Text { key:"row67", text:"67", height:20 }
            Text { key:"row68", text:"68", height:20 }
            Text { key:"row69", text:"69", height:20 }
            Text { key:"row70", text:"70", height:20 }
            Text { key:"row71", text:"71", height:20 }
            Text { key:"row72", text:"72", height:20 }
            Text { key:"row73", text:"73", height:20 }
            Text { key:"row74", text:"74", height:20 }
            Text { key:"row75", text:"75", height:20 }
            Text { key:"row76", text:"76", height:20 }
            Text { key:"row77", text:"77", height:20 }
            Text { key:"row78", text:"78", height:20 }
            Text { key:"row79", text:"79", height:20 }
            Text { key:"row80", text:"80", height:20 }
            Text { key:"row81", text:"81", height:20 }
            Text { key:"row82", text:"82", height:20 }
            Text { key:"row83", text:"83", height:20 }
            Text { key:"row84", text:"84", height:20 }
            Text { key:"row85", text:"85", height:20 }
            Text { key:"row86", text:"86", height:20 }
            Text { key:"row87", text:"87", height:20 }
            Text { key:"row88", text:"88", height:20 }
            Text { key:"row89", text:"89", height:20 }
            Text { key:"row90", text:"90", height:20 }
            Text { key:"row91", text:"91", height:20 }
            Text { key:"row92", text:"92", height:20 }
            Text { key:"row93", text:"93", height:20 }
            Text { key:"row94", text:"94", height:20 }
            Text { key:"row95", text:"95", height:20 }
            Text { key:"row96", text:"96", height:20 }
            Text { key:"row97", text:"97", height:20 }
            Text { key:"row98", text:"98", height:20 }
            Text { key:"row99", text:"99", height:20 }
        });
    }
    let view = ui::hot::last_registered_view_id().unwrap();
    let scroll = tree.children(root)[0];
    tree.compute_layout(
        root,
        engine::taffy::Size {
            width: 400.0,
            height: 400.0,
        },
    );
    assert!(tree.scroll_max(scroll)[1] > 0.0);
    tree.set_scroll_offset(scroll, [0.0, 80.0]);
    let before = tree.scroll_offset(scroll);
    let mut ir = String::from("Scroll { key: \"scroll\", height: 200, direction: \"vertical\"");
    for i in 0..100 {
        ir.push_str(&format!(
            " Text {{ key: \"row{i}\", text: \"{i}\", height: 20{} }}",
            if i == 0 {
                " background: \"#112233\""
            } else {
                ""
            }
        ));
    }
    ir.push_str(" }");
    let parsed = ui_view::parse_view(ir.parse().unwrap()).unwrap();
    ui::hot::apply(&mut tree, &view, &ui_view::encode(&parsed)).unwrap();
    assert_eq!(tree.scroll_offset(scroll), before);
    scope.dismount(&mut tree);
}
