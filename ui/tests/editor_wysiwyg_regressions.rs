//! Regresiones públicas de layout, pintado, entrada y composición en editores.
#![cfg(debug_assertions)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use engine::config::ImeEvent;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::scene::Scene;
use engine::state::Signal;
use engine::taffy::{Size, Style};
use engine::text::TextStyle;
use engine::text::{TextAlign, TextLayoutOptions};
use engine::text_edit::TextEditSnapshot;
use engine::text_input::TextInputAction;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{ContextStore, Scope, UiContext};

const TRANSPARENT: [f32; 4] = [0.0, 0.0, 0.0, 0.0];
const CARET_RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn field_for(view_id: &str, key: &str) -> Rc<RefCell<ui::controls::text_field::TextFieldHandle>> {
    match ui::hot::editor_handle_for_test(view_id, key).expect("TextField registrado") {
        ui::hot::EditorHandle::TextField(field) => field,
        ui::hot::EditorHandle::TextArea(_) => panic!("se esperaba TextField"),
    }
}

fn area_for(view_id: &str, key: &str) -> Rc<RefCell<ui::controls::text_area::TextAreaHandle>> {
    match ui::hot::editor_handle_for_test(view_id, key).expect("TextArea registrada") {
        ui::hot::EditorHandle::TextArea(area) => area,
        ui::hot::EditorHandle::TextField(_) => panic!("se esperaba TextArea"),
    }
}

fn key(key: EngineKey) -> KeyInfo {
    KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers::default(),
    }
}

fn is_within(tree: &WidgetTree, mut id: WidgetId, ancestor: WidgetId) -> bool {
    loop {
        if id == ancestor {
            return true;
        }
        let Some(parent) = tree.parent(id) else {
            return false;
        };
        id = parent;
    }
}

fn collect_text_nodes(tree: &WidgetTree, root: WidgetId, text: &str) -> Vec<WidgetId> {
    let mut pending = vec![root];
    let mut found = Vec::new();
    while let Some(id) = pending.pop() {
        if matches!(tree.paint(id), Paint::Text { content, .. } if content == text) {
            found.push(id);
        }
        pending.extend(tree.children(id).iter().copied());
    }
    found
}

fn lines_in_scene(scene: &Scene) -> Vec<(f32, f32, f32)> {
    let mut lines: Vec<(f32, f32, f32)> = Vec::new();
    for span in scene.text_spans() {
        for glyph in &span.glyphs {
            let line = lines
                .iter_mut()
                .find(|(baseline, _, _)| (*baseline - glyph.y).abs() < 0.1);
            if let Some((_, min_x, max_x)) = line {
                *min_x = min_x.min(glyph.x);
                *max_x = max_x.max(glyph.x);
            } else {
                lines.push((glyph.y, glyph.x, glyph.x));
            }
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines
}

#[test]
fn view_textfield_explicit_transparency_wins_over_all_control_states() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column {
            key: "root",
            TextField {
                key: "field",
                text: "Título",
                background: "#00000000",
                border: 0,
                padding: 0
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let field = field_for(&view_id, "field");
    let id = field.borrow().id();

    assert_eq!(tree.paint(id), &Paint::Solid { color: TRANSPARENT });
    assert_eq!(tree.border(id).unwrap().width, 0.0);

    field.borrow_mut().focus(&mut tree);
    assert_eq!(tree.focused(), Some(id));
    assert_eq!(field.borrow().selection(), None, "foco no selecciona todo");
    assert_eq!(tree.paint(id), &Paint::Solid { color: TRANSPARENT });
    field.borrow().reset_background(&mut tree);
    let themed_focus_paint = tree.paint(id).clone();
    assert_ne!(
        themed_focus_paint,
        Paint::Solid { color: TRANSPARENT },
        "sin override debe aparecer el fondo de foco del tema"
    );
    field.borrow().set_background(&mut tree, TRANSPARENT);
    assert_eq!(tree.paint(id), &Paint::Solid { color: TRANSPARENT });
    field.borrow().reset_background(&mut tree);
    assert_eq!(
        tree.paint(id),
        &themed_focus_paint,
        "quitar el override enfocado debe restaurar el fondo de foco"
    );
    field.borrow().set_background(&mut tree, TRANSPARENT);

    assert!(
        !tree.try_invoke_on_hover_enter(id),
        "TextField no registra un estado de hover independiente"
    );
    assert_eq!(tree.paint(id), &Paint::Solid { color: TRANSPARENT });

    field.borrow_mut().set_disabled(&mut tree, true);
    assert_eq!(tree.paint(id), &Paint::Solid { color: TRANSPARENT });

    field.borrow_mut().set_disabled(&mut tree, false);
    field.borrow().set_background(&mut tree, TRANSPARENT);
    field.borrow_mut().focus(&mut tree);
    field.borrow().reset_background(&mut tree);
    assert_ne!(tree.paint(id), &Paint::Solid { color: TRANSPARENT });
    scope.dismount(&mut tree);
}

#[test]
fn editors_in_column_fill_the_available_width_and_receive_right_edge_hits() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column {
            key: "column",
            width: "100%",
            height: "100%",
            align: "stretch",
            TextField { key: "field", text: "x", padding: 0 }
            TextArea { key: "area", text: "y", padding: 0 }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let field = field_for(&view_id, "field");
    let area = area_for(&view_id, "area");
    assert!(tree.compute_layout(
        root,
        Size {
            width: 320.0,
            height: 220.0,
        }
    ));

    let field_id = field.borrow().id();
    let area_id = area.borrow().id();
    assert!((tree.layout(field_id).unwrap().size.width - 320.0).abs() < 1.0);
    assert!((tree.layout(area_id).unwrap().size.width - 320.0).abs() < 1.0);
    let field_layout = tree.layout(field_id).unwrap();
    let point = [
        field_layout.location.x + field_layout.size.width - 1.0,
        field_layout.location.y + field_layout.size.height * 0.5,
    ];
    let hit = engine::input::hit_test(&tree, [320.0, 220.0], point)
        .expect("el borde derecho del editor debe tener hit");
    assert!(
        is_within(&tree, hit, field_id),
        "el hit derecho debe pertenecer al subárbol del TextField: {hit:?}"
    );
    scope.dismount(&mut tree);
}

#[ui::component]
fn CenteredWrappedText(ui: &mut UiContext<'_>, content: String) -> WidgetId {
    ui.text(content)
        .font_size(18.0)
        .line_height(1.5)
        .text_align(TextAlign::Center)
        .width(ui::percent(100.0))
        .mount()
        .id()
}

#[ui::component]
fn CenteredLongTitle(ui: &mut UiContext<'_>, content: String) -> WidgetId {
    ui.text(content)
        .font_size(30.0)
        .weight(700.0)
        .line_height(1.15)
        .text_align(TextAlign::Center)
        .width(ui::percent(100.0))
        .mount()
        .id()
}

#[test]
fn centered_text_wraps_within_the_padded_scroll_content_width() {
    let content =
        "Aprendé a estructurar tus ideas con bloques flexibles para escribir con claridad."
            .to_owned();
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Scroll {
            key: "scroll",
            direction: "vertical",
            width: 320,
            height: 180,
            Column {
                key: "content",
                width: "100%",
                padding: 20,
                align: "stretch",
                CenteredWrappedText { key: "description", content: { content.clone() } }
            }
        });
    }
    assert!(tree.compute_layout(
        root,
        Size {
            width: 320.0,
            height: 180.0,
        }
    ));
    let text_nodes = collect_text_nodes(&tree, root, &content);
    assert_eq!(text_nodes.len(), 1);
    let text_id = text_nodes[0];
    let text_width = tree.layout(text_id).unwrap().size.width;
    assert!((text_width - 280.0).abs() < 2.0, "ancho real: {text_width}");

    let mut scene = Scene::default();
    tree.build_scene(&mut scene);
    let lines = lines_in_scene(&scene);
    assert!(lines.len() >= 2, "el texto debe envolver: {lines:?}");
    for (_, min_x, max_x) in lines {
        let center = (min_x + max_x) * 0.5;
        assert!(
            (center - text_width * 0.5).abs() < 18.0,
            "línea centrada en {center}, ancho del bloque {text_width}"
        );
    }
    scope.dismount(&mut tree);
}

#[test]
fn centered_long_title_wraps_within_the_padded_content_width() {
    let title = "Guía de Bloques de Thinkly".to_owned();
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column {
            key: "root",
            width: "100%",
            height: "100%",
            Scroll {
                key: "scroll",
                direction: "vertical",
                grow: 1,
                shrink: 1,
                Column {
                    key: "content",
                    padding: 20,
                    align: "stretch",
                    CenteredLongTitle { key: "title", content: { title.clone() } }
                }
            }
        });
    }
    assert!(tree.compute_layout(
        root,
        Size {
            width: 320.0,
            height: 180.0,
        }
    ));
    let title_id = collect_text_nodes(&tree, root, &title)
        .into_iter()
        .next()
        .expect("título montado");
    assert!(
        (tree.layout(title_id).unwrap().size.width - 280.0).abs() < 2.0,
        "el título debe medir el ancho disponible, no su línea intrínseca"
    );

    let mut scene = Scene::default();
    tree.build_scene(&mut scene);
    let lines = lines_in_scene(&scene);
    assert!(lines.len() >= 2, "el título largo debe envolver: {lines:?}");
    let text_width = tree.layout(title_id).unwrap().size.width;
    for (_, min_x, max_x) in lines {
        assert!(min_x >= 0.0, "glifo desbordado a la izquierda: {min_x}");
        assert!(
            max_x <= text_width,
            "glifo desbordado a la derecha: {max_x} > {text_width}"
        );
    }
    scope.dismount(&mut tree);
}

struct Block {
    id: u32,
    text: Signal<String>,
}

impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

struct BlockModel {
    blocks: Signal<Vec<Arc<Block>>>,
}

#[ui::component]
fn AutoHeightBlock(ui: &mut UiContext<'_>, block: std::sync::Arc<crate::Block>) -> WidgetId {
    ui.text_area()
        .value(block.text.get())
        .font_size(16.0)
        .line_height(1.4)
        .text_color([0.9, 0.9, 0.9, 1.0])
        .fill_width()
        .auto_height()
        .no_border()
        .padding_x(0.0)
        .padding_y(0.0)
        .mount()
        .expect("ContextStore del área")
        .id()
}

#[ui::component]
fn ReadingBlock(ui: &mut UiContext<'_>, block: std::sync::Arc<crate::Block>) -> WidgetId {
    ui.text(block.text.get())
        .font_size(16.0)
        .line_height(1.4)
        .width(ui::percent(100.0))
        .mount()
        .id()
}

#[test]
fn keyed_component_blocks_with_auto_height_and_text_are_laid_out_and_painted() {
    let texts = [
        "Primer bloque con bastante texto para que el área automática calcule varias líneas sin perder su ancho.".to_owned(),
        "Segundo bloque: la identidad de la fila se conserva aunque cambie el contenido.".to_owned(),
    ];
    let model = BlockModel {
        blocks: Signal::new(
            texts
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    Arc::new(Block {
                        id: index as u32 + 1,
                        text: Signal::new(text.clone()),
                    })
                })
                .collect(),
        ),
    };
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&store);
        let _ = ui::view!(ui => Column {
            key: "root",
            width: "100%",
            height: "100%",
            Scroll { key: "editing", direction: "vertical", width: "100%", height: 190,
                Column { key: "editing-blocks", width: "100%", align: "stretch", gap: 12,
                    for block in model.blocks, key = block.id {
                        Row { key: "editing-row", align: "stretch",
                            Column { key: "focus-bar", width: 2, background: "#0A0B14" }
                            Column { key: "block-content", grow: 1, shrink: 1,
                                AutoHeightBlock { key: "editor", block: { block.clone() } }
                            }
                        }
                    }
                }
            }
            Scroll { key: "reading", direction: "vertical", width: "100%", height: 190,
                Column { key: "reading-blocks", width: "100%", align: "stretch", gap: 12,
                    for block in model.blocks, key = block.id {
                        Row { key: "reading-row", align: "stretch",
                            Column { key: "quiet-bar", width: 2, background: "#0A0B14" }
                            Column { key: "block-content", grow: 1, shrink: 1,
                                ReadingBlock { key: "text", block: { block.clone() } }
                            }
                        }
                    }
                }
            }
        });
    }
    assert!(tree.compute_layout(
        root,
        Size {
            width: 360.0,
            height: 400.0,
        }
    ));

    for text in &texts {
        let nodes = collect_text_nodes(&tree, root, text);
        assert_eq!(nodes.len(), 2, "edición y lectura deben montar {text:?}");
        assert!(
            nodes.iter().all(|id| tree
                .layout(*id)
                .is_some_and(|layout| layout.size.width > 0.0 && layout.size.height > 0.0)),
            "ambos modos deben tener geometría visible"
        );
    }
    let mut scene = Scene::default();
    tree.build_scene(&mut scene);
    assert!(
        scene
            .text_spans()
            .iter()
            .any(|span| !span.glyphs.is_empty()),
        "los bloques deben llegar a la escena de pintura"
    );
    scope.dismount(&mut tree);
}

type SharedAreaHandle = Rc<RefCell<ui::controls::text_area::TextAreaHandle>>;
type SharedAreaHandleSlot = Rc<RefCell<Option<SharedAreaHandle>>>;

#[ui::component]
fn LongCaretArea(
    ui: &mut UiContext<'_>,
    content: String,
    handle_slot: crate::SharedAreaHandleSlot,
) -> WidgetId {
    let area = ui
        .text_area()
        .value(content)
        .font_size(18.0)
        .line_height(1.4)
        .text_color([1.0, 1.0, 1.0, 1.0])
        .caret_color(CARET_RED)
        .fill_width()
        .auto_height()
        .no_border()
        .padding_x(0.0)
        .padding_y(0.0)
        .mount()
        .expect("ContextStore del área");
    let id = area.id();
    let scope = ui.scope().clone();
    let handle = std::rc::Rc::new(std::cell::RefCell::new(area));
    *handle_slot.borrow_mut() = Some(std::rc::Rc::clone(&handle));
    ui::hot::register_live_editor(
        ui.tree().id(),
        &scope,
        ui::hot::EditorHandle::TextArea(std::rc::Rc::clone(&handle)),
    );
    id
}

#[test]
fn ime_avoidance_reveals_the_caret_line_not_only_an_oversized_editor() {
    let content = (0..28)
        .map(|index| format!("Línea número {index} con contenido de prueba"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let handle_slot = Rc::new(RefCell::new(None));
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&store);
        let _ = ui::view!(ui => Scroll {
            key: "scroll",
            direction: "vertical",
            width: "100%",
            height: "100%",
            Column { key: "content", width: "100%", align: "stretch",
                Column { key: "before", height: 300 }
                LongCaretArea {
                    key: "area",
                    content: { content },
                    handle_slot: { Rc::clone(&handle_slot) }
                }
            }
        });
    }
    assert!(tree.compute_layout(
        root,
        Size {
            width: 320.0,
            height: 220.0,
        }
    ));
    let area = handle_slot
        .borrow()
        .as_ref()
        .expect("TextArea montada")
        .clone();
    area.borrow().set_caret(&mut tree, 0);
    area.borrow().focus(&mut tree);
    tree.set_ime_keyboard_inset_for_test(90.0);
    assert!(tree.compute_layout(
        root,
        Size {
            width: 320.0,
            height: 220.0,
        }
    ));
    tree.run_ime_avoidance_post_layout_for_test([320.0, 220.0]);

    let mut scene = Scene::default();
    tree.build_scene(&mut scene);
    let caret = scene
        .rects()
        .iter()
        .find(|rect| rect.color == CARET_RED && rect.size[0] <= 3.0)
        .expect("caret visible en la escena");
    assert!(
        caret.position[1] >= -1.0 && caret.position[1] + caret.size[1] <= 131.0,
        "el caret debe quedar arriba del teclado: {:?}",
        caret
    );
    scope.dismount(&mut tree);
}

#[test]
fn arrow_home_end_and_centered_taps_move_the_caret_without_selecting_all() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column {
            key: "root",
            width: "100%",
            TextField {
                key: "field",
                text: "ab.c",
                font_size: 20,
                text_align: "center",
                background: "#00000000",
                border: 0,
                padding: 0
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let field = field_for(&view_id, "field");
    let field_id = field.borrow().id();
    assert!(tree.compute_layout(
        root,
        Size {
            width: 320.0,
            height: 80.0,
        }
    ));

    field.borrow_mut().set_text_and_caret(&mut tree, "ab.c", 2);
    field.borrow_mut().focus(&mut tree);
    assert!(tree.invoke_on_key(field_id, &key(EngineKey::ArrowLeft)));
    assert_eq!(field.borrow().caret(), 1);
    assert!(tree.invoke_on_key(field_id, &key(EngineKey::ArrowRight)));
    assert_eq!(field.borrow().caret(), 2);
    assert!(tree.invoke_on_key(field_id, &key(EngineKey::Home)));
    assert_eq!(field.borrow().caret(), 0);
    assert!(tree.invoke_on_key(field_id, &key(EngineKey::End)));
    assert_eq!(field.borrow().caret(), 4);

    let content_width = tree.layout(field_id).unwrap().content_box_width();
    let text_layout = tree.text_system_mut().layout_text_with_options(
        "ab.c",
        &TextStyle {
            font_size: 20.0,
            family: None,
            weight: None,
        },
        Some(content_width),
        false,
        0.0,
        TextLayoutOptions {
            align: TextAlign::Center,
            ..TextLayoutOptions::default()
        },
    );
    let point = [
        tree.layout(field_id).unwrap().location.x + text_layout.caret_x(0),
        tree.layout(field_id).unwrap().location.y
            + tree.layout(field_id).unwrap().size.height * 0.5,
    ];
    tree.invoke_on_click_at(field_id, point);
    assert_eq!(field.borrow().caret(), 0, "tap sobre el primer borde");
    assert_eq!(field.borrow().selection(), None);
    scope.dismount(&mut tree);
}

#[test]
fn active_preedit_is_confirmed_before_enter_split_and_programmatic_replacement() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let entered = Rc::new(RefCell::new(Vec::<TextEditSnapshot>::new()));
    let sink = Rc::clone(&entered);
    let area = {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&store);
        ui.text_area()
            .value("ñandú ")
            .on_enter(move |_tree, snapshot| {
                sink.borrow_mut().push(snapshot.clone());
                true
            })
            .mount()
            .expect("TextArea montada")
    };
    area.focus(&mut tree);
    assert!(area.handle_ime_event(
        &mut tree,
        &ImeEvent::Preedit {
            text: "café".to_owned(),
            cursor: Some((4, 4)),
        }
    ));
    assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_owned())));
    assert_eq!(area.value(&tree), "ñandú café");
    assert_eq!(entered.borrow()[0].text, "ñandú café");

    area.set_text_and_caret(&mut tree, "ñandú c", 7);
    assert_eq!(area.value(&tree), "ñandú c");
    let second = {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&store);
        ui.text_area().value("").mount().expect("segundo TextArea")
    };

    // Un reemplazo mientras todavía hay preedit también lo descarta de manera
    // coherente, tanto en el editor original como en uno recién montado.
    assert!(area.handle_ime_event(
        &mut tree,
        &ImeEvent::Preedit {
            text: "ñ".to_owned(),
            cursor: Some((2, 2)),
        }
    ));
    area.set_text_and_caret(&mut tree, "ñandú", 5);
    assert_eq!(area.value(&tree), "ñandú");

    second.focus(&mut tree);
    assert!(second.handle_ime_event(
        &mut tree,
        &ImeEvent::Preedit {
            text: "á".to_owned(),
            cursor: Some((1, 1)),
        }
    ));
    second.set_text_and_caret(&mut tree, "café", 4);
    assert_eq!(second.value(&tree), "café");
    scope.dismount(&mut tree);
}

#[test]
fn view_ime_action_is_selectable_and_hot_removal_restores_the_default() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column {
            key: "root",
            TextField { key: "field", text: "", ime_action: "enter" }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let field = field_for(&view_id, "field");
    let field_id = field.borrow().id();
    assert_eq!(field.borrow().ime_action(), TextInputAction::None);

    let next = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root", TextField { key: "field", text: "", ime_action: "next" } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &next).expect("acción IME hot");
    assert_eq!(field.borrow().id(), field_id, "hot conserva el editor");
    assert_eq!(field.borrow().ime_action(), TextInputAction::Next);

    let reset = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root", TextField { key: "field", text: "" } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &reset).expect("restaurar default");
    assert_eq!(field.borrow().ime_action(), TextInputAction::Done);
    scope.dismount(&mut tree);
}
