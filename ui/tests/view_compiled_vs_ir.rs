#![allow(clippy::type_complexity)] // instantánea estructural en tupla, solo en este test
//! Asegura que la IR textual produce el mismo árbol que la expansión compilada.
#![cfg(feature = "view-runtime")]
use engine::{
    taffy::Style,
    tree::{Paint, WidgetId, WidgetTree},
};
use ui::{Scope, UiContext};

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}
fn snapshot(
    tree: &WidgetTree,
    root: WidgetId,
) -> Vec<(
    Paint,
    engine::taffy::Style,
    Option<f32>,
    Option<engine::tree::Border>,
    Option<f32>,
)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        out.push((
            tree.paint(id).clone(),
            tree.style(id).clone(),
            tree.corner_radius(id),
            tree.border(id),
            tree.opacity(id),
        ));
        stack.extend(tree.children(id).iter().rev().copied());
    }
    out
}

const SOURCE: &str = r##"Column { key: "root", padding: 6, gap: 5, background: "#112233", radius: 4, border: 1, border_color: "#ABCDEF", opacity: 0.8,
 Row { key: "row", gap: 3, Text { key: "text", text: "Hola", font_size: 17, color: "#223344", weight: "bold", margin: 2 }
 Button { key: "button", text: "Enviar", border: 1, border_color: "#445566", opacity: 0.9 }
 TextField { key: "field", text: "valor", placeholder: "buscar", width: 120, color: "#556677", background: "#EEEEEE", opacity: 0.7 }
 TextArea { key: "area", text: "multi", placeholder: "escribir", width: 140, height: 50, color: "#667788" }
 Checkbox { key: "check", label: "Activo", color: "#778899", check_color: "#00AA44" }
 Scroll { key: "scroll", width: 180, height: 70, grow: 1, shrink: 0, direction: "vertical", padding: 2, gap: 4, Text { key: "inside", text: "contenido", height: 100 } }
 } }"##;

#[test]
fn view_compilada_e_ir_interpretada_coinciden_en_todos_los_kinds_y_estilos() {
    let mut tree = WidgetTree::new();
    let a = host(&mut tree);
    let mut other = WidgetTree::new();
    let b = host(&mut other);
    let mut sa = Scope::new();
    let mut sb = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &sa, a).unwrap();
        let _ = ui::view!(ui => Column { key:"root", padding:6, gap:5, background:"#112233", radius:4, border:1, border_color:"#ABCDEF", opacity:0.8,
          Row { key:"row", gap:3, Text { key:"text", text:"Hola", font_size:17, color:"#223344", weight:"bold", margin:2 } }
          Button { key:"button", text:"Enviar", border:1, border_color:"#445566", opacity:0.9 }
          TextField { key:"field", text:"valor", placeholder:"buscar", width:120, color:"#556677", background:"#EEEEEE", opacity:0.7 }
          TextArea { key:"area", text:"multi", placeholder:"escribir", width:140, height:50, color:"#667788" }
          Checkbox { key:"check", label:"Activo", color:"#778899", check_color:"#00AA44" }
          Scroll { key:"scroll", width:180, height:70, grow:1, shrink:0, direction:"vertical", padding:2, gap:4, Text { key:"inside", text:"contenido", height:100 } }
        });
    }
    let node = ui::view_runtime::parse(SOURCE.parse().unwrap()).unwrap();
    {
        let mut ui = UiContext::new(&mut other, &sb, b).unwrap();
        ui::view_runtime::mount_ir(&mut ui, &node, &ui::view_runtime::Env).unwrap();
    }
    let left = snapshot(&tree, tree.children(a)[0]);
    let right = snapshot(&other, other.children(b)[0]);
    assert!(
        left.iter()
            .any(|(_, style, ..)| { style.flex_grow == 1.0 && style.flex_shrink == 0.0 })
    );
    assert!(
        right
            .iter()
            .any(|(_, style, ..)| { style.flex_grow == 1.0 && style.flex_shrink == 0.0 })
    );
    assert_eq!(left.len(), right.len());
    for (i, (l, r)) in left.iter().zip(&right).enumerate() {
        assert_eq!(l.0, r.0, "paint node {i}");
        if l.1 != r.1 {
            panic!(
                "style node {i}: left(padding={:?},margin={:?},size={:?},gap={:?},flex={:?}) right(padding={:?},margin={:?},size={:?},gap={:?},flex={:?})",
                l.1.padding,
                l.1.margin,
                l.1.size,
                l.1.gap,
                l.1.flex_direction,
                r.1.padding,
                r.1.margin,
                r.1.size,
                r.1.gap,
                r.1.flex_direction
            );
        }
        assert_eq!((l.2, l.3, l.4), (r.2, r.3, r.4), "aux node {i}");
    }
    sa.dismount(&mut tree);
    sb.dismount(&mut other);
}

#[test]
fn runtime_rechaza_referencias_sin_resolver() {
    let node = ui::view_runtime::parse(
        r##"Text { key: "bound", text: bind(model.text) }"##
            .parse()
            .unwrap(),
    )
    .unwrap();
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    assert!(matches!(
      ui::view_runtime::mount_ir(&mut ui,&node,&ui::view_runtime::Env),
      Err(ui::view_runtime::MountError::MissingReference(path)) if path=="model.text"
    ));
}
