//! P056 con páginas, componentes y Hot Reload reales: un gesto termina cuando su
//! destino se cubre o se desmonta, y no pasa a la página siguiente.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use engine::config::FrameInfo;
use engine::input::test_support::{Pointer, send};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::{Size, Style, prelude::length};
use engine::tree::{Paint, WidgetId, WidgetTree};
use engine::{EngineConfig, InputState};
use ui::list::KeyedList;
use ui::nav::Navigator;
use ui::{Scope, UiContext};

const VIEWPORT: [f32; 2] = [360.0, 640.0];

/// El hub reactivo y el registro de vistas son del proceso.
static LOCK: Mutex<()> = Mutex::new(());
fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

type Log = Rc<RefCell<Vec<String>>>;

/// Caja de 200×100 con arrastre (ratón y dedo) y click anotados.
fn draggable(tree: &mut WidgetTree, parent: WidgetId, name: &str, log: &Log) -> WidgetId {
    let style = Style {
        size: Size {
            width: length(200.0),
            height: length(100.0),
        },
        flex_shrink: 0.0,
        ..Style::default()
    };
    let id = tree.create_widget(Some(parent), style, Paint::None);
    let (l, n) = (log.clone(), name.to_string());
    let _ = tree.add_drag_listener(
        id,
        Box::new(move |_, i| l.borrow_mut().push(format!("{n}:{:?}", i.phase))),
    );
    let (l, n) = (log.clone(), name.to_string());
    let _ = tree.add_touch_drag_listener(
        id,
        Box::new(move |_, i| l.borrow_mut().push(format!("{n}:{:?}", i.phase))),
    );
    let (l, n) = (log.clone(), name.to_string());
    tree.set_on_click(
        id,
        Box::new(move |_, _| l.borrow_mut().push(format!("{n}:click"))),
    );
    id
}

struct Hand {
    input: InputState,
    now: Instant,
    touch: bool,
}

impl Hand {
    fn new(touch: bool) -> Self {
        Self {
            input: InputState::new(),
            now: Instant::now(),
            touch,
        }
    }
    fn send(&mut self, tree: &mut WidgetTree, pointer: Pointer) {
        self.now += Duration::from_millis(10);
        send(&mut self.input, tree, VIEWPORT, pointer, self.now);
    }
    fn down(&mut self, tree: &mut WidgetTree, at: [f32; 2]) {
        if self.touch {
            self.send(tree, Pointer::TouchDown(1, at));
        } else {
            self.send(tree, Pointer::Move(at));
            self.send(tree, Pointer::Down);
        }
    }
    fn moved(&mut self, tree: &mut WidgetTree, at: [f32; 2]) {
        let pointer = if self.touch {
            Pointer::TouchMove(1, at)
        } else {
            Pointer::Move(at)
        };
        self.send(tree, pointer);
    }
    fn up(&mut self, tree: &mut WidgetTree, at: [f32; 2]) {
        if self.touch {
            self.send(tree, Pointer::TouchUp(1, at));
        } else {
            self.send(tree, Pointer::Move(at));
            self.send(tree, Pointer::Up);
        }
    }
}

/// Centro de `id` en la ventana.
fn center(tree: &WidgetTree, id: WidgetId) -> [f32; 2] {
    let size = tree.layout(id).unwrap().size;
    let mut at = [size.width / 2.0, size.height / 2.0];
    let mut current = Some(id);
    while let Some(widget) = current {
        let location = tree.layout(widget).unwrap().location;
        at = [at[0] + location.x, at[1] + location.y];
        current = tree.parent(widget);
    }
    at
}

// ------------------------------------------------------------- Navegación

struct App {
    tree: WidgetTree,
    config: EngineConfig,
    nav: Navigator,
    log: Log,
    ids: Rc<RefCell<std::collections::HashMap<String, WidgetId>>>,
}

fn app(pages: &[&str]) -> App {
    let nav = Navigator::new();
    let log = Log::default();
    let ids = Rc::new(RefCell::new(std::collections::HashMap::new()));
    for name in ["a", "b", "c"] {
        let (log, ids) = (log.clone(), ids.clone());
        nav.route(name, move |ui, _| {
            let parent = ui.parent();
            let id = draggable(ui.tree_mut(), parent, name, &log);
            ids.borrow_mut().insert(name.to_string(), id);
        });
    }
    nav.start(pages[0]);
    for page in &pages[1..] {
        nav.push(*page);
    }
    let mut config = ui::app::config(ui::app::App::new("nav-interaction").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut app = App {
        tree,
        config,
        nav,
        log,
        ids,
    };
    app.frame();
    app
}

fn layout(tree: &mut WidgetTree) {
    let root = tree.root().unwrap();
    tree.compute_layout(
        root,
        Size {
            width: VIEWPORT[0],
            height: VIEWPORT[1],
        },
    );
}

impl App {
    fn frame(&mut self) {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        layout(&mut self.tree);
    }
    fn id(&self, name: &str) -> WidgetId {
        self.ids.borrow()[name]
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
    /// Gesto completo sobre la página visible `name`.
    fn assert_usable(&mut self, hand: &mut Hand, name: &str) {
        self.take();
        // Mientras anima, el motor no entrega toques a las páginas.
        if let Some(transition) = self.tree.active_view_transition() {
            self.tree.skip_view_transition(transition);
        }
        let at = center(&self.tree, self.id(name));
        hand.down(&mut self.tree, at);
        hand.moved(&mut self.tree, [at[0] + 30.0, at[1]]);
        hand.up(&mut self.tree, [at[0] + 40.0, at[1]]);
        let log = self.take();
        assert_eq!(log.first(), Some(&format!("{name}:Started")));
        assert_eq!(log.last(), Some(&format!("{name}:Ended")));
    }
}

/// Arrastra en la última página, ejecuta `change` y sigue arrastrando.
fn navigates(pages: &[&str], expected: &[&str], visible: &str, change: impl Fn(&mut App)) {
    for touch in [false, true] {
        for transition in [false, true] {
            let mut t = app(pages);
            if transition {
                t.nav.transition(200.0);
            }
            let mut hand = Hand::new(touch);
            let at = center(&t.tree, t.id(pages[pages.len() - 1]));
            hand.down(&mut t.tree, at);
            hand.moved(&mut t.tree, [at[0] + 30.0, at[1]]);
            t.take();
            change(&mut t);
            t.frame();
            hand.moved(&mut t.tree, [at[0] + 40.0, at[1]]);
            hand.moved(&mut t.tree, at);
            hand.up(&mut t.tree, at);
            assert_eq!(t.take(), expected, "touch={touch} transition={transition}");
            t.assert_usable(&mut hand, visible);
        }
    }
}

#[test]
fn p056_push_cancels_the_covered_drag() {
    navigates(&["a"], &["a:Cancelled"], "b", |t| t.nav.push("b"));
}

#[test]
fn p056_push_and_pop_before_the_next_event() {
    navigates(&["a"], &["a:Cancelled"], "a", |t| {
        t.nav.push("b");
        t.frame();
        assert!(t.nav.pop());
    });
}

#[test]
fn p056_pop_and_replace_drop_the_drag_of_the_closed_page() {
    navigates(&["a", "b"], &[], "a", |t| assert!(t.nav.pop()));
    navigates(&["a", "b"], &[], "c", |t| t.nav.replace("c"));
    // Misma ruta, otra apertura: la página nueva no hereda el gesto.
    navigates(&["a"], &[], "a", |t| t.nav.replace("a"));
}

/// P055 y P056 juntos: la navegación inválida no interrumpe el arrastre.
#[test]
fn p056_invalid_replace_keeps_the_drag() {
    for touch in [false, true] {
        let mut t = app(&["a"]);
        let mut hand = Hand::new(touch);
        let at = center(&t.tree, t.id("a"));
        hand.down(&mut t.tree, at);
        hand.moved(&mut t.tree, [at[0] + 30.0, at[1]]);
        t.nav.replace("no-existe");
        t.frame();
        hand.moved(&mut t.tree, [at[0] + 40.0, at[1]]);
        hand.up(&mut t.tree, [at[0] + 40.0, at[1]]);
        let log = t.take();
        assert_eq!(log[..2], ["a:Started", "a:Moved"]);
        assert_eq!(log.last().unwrap(), "a:Ended");
    }
}

#[test]
fn p056_navigation_from_the_drag_callback() {
    for touch in [false, true] {
        let mut t = app(&["a"]);
        let nav = t.nav.clone();
        let go = move |phase| {
            if phase == engine::drag::DragPhase::Moved && nav.current().as_deref() == Some("a") {
                nav.push("b");
            }
        };
        let (id, g) = (t.id("a"), go.clone());
        let _ = t
            .tree
            .add_drag_listener(id, Box::new(move |_, i| g(i.phase)));
        let _ = t
            .tree
            .add_touch_drag_listener(id, Box::new(move |_, i| go(i.phase)));
        let mut hand = Hand::new(touch);
        let at = center(&t.tree, id);
        hand.down(&mut t.tree, at);
        hand.moved(&mut t.tree, [at[0] + 30.0, at[1]]);
        hand.moved(&mut t.tree, [at[0] + 40.0, at[1]]);
        t.frame();
        hand.up(&mut t.tree, at);
        assert_eq!(t.take(), ["a:Started", "a:Moved", "a:Cancelled"]);
        t.assert_usable(&mut hand, "b");
    }
}

/// BACK con el dedo apoyado y navegación rápida.
#[test]
fn p056_tap_started_before_the_navigation_does_not_click() {
    for touch in [false, true] {
        let mut t = app(&["a"]);
        let mut hand = Hand::new(touch);
        for (change, page) in [("b", "b"), ("", "a")] {
            let at = center(&t.tree, t.id(t.nav.current().unwrap().as_str()));
            hand.down(&mut t.tree, at);
            if change.is_empty() {
                assert!(t.nav.pop());
            } else {
                t.nav.push(change);
            }
            t.frame();
            hand.up(&mut t.tree, at);
            assert_eq!(t.take(), [""; 0], "touch={touch} {page}");
            assert_eq!(t.nav.current().as_deref(), Some(page));
        }
    }
}

// ------------------------------------------------------- Componentes reales

struct View {
    tree: WidgetTree,
    scope: Scope,
    page: WidgetId,
}

fn view() -> View {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let style = Style {
        flex_direction: engine::taffy::FlexDirection::Column,
        ..Style::default()
    };
    let page = tree.create_widget(Some(root), style, Paint::None);
    View {
        tree,
        scope: Scope::new(),
        page,
    }
}

impl View {
    fn drain(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        layout(&mut self.tree);
    }
}

/// Desmontar el componente arrastrado suelta también lo que capturó.
#[test]
fn p056_dismounted_component_is_not_kept_alive() {
    let _lock = lock();
    let mut v = view();
    let owner = Scope::new();
    let log = Log::default();
    let id = draggable(&mut v.tree, v.page, "x", &log);
    let mut component = owner.child();
    component.bind(&v.tree).unwrap();
    component.own_in(&v.tree, id).unwrap();
    layout(&mut v.tree);
    let mut hand = Hand::new(false);
    let at = center(&v.tree, id);
    hand.down(&mut v.tree, at);
    hand.moved(&mut v.tree, [at[0] + 30.0, at[1]]);
    component.dismount(&mut v.tree);
    hand.moved(&mut v.tree, at);
    hand.up(&mut v.tree, at);
    assert_eq!(*log.borrow(), ["x:Started"]);
    assert_eq!(Rc::strong_count(&log), 1, "nada retiene el componente");
}

#[test]
fn p056_reordering_rows_keeps_the_drag_and_removing_the_row_ends_it() {
    let _lock = lock();
    let mut v = view();
    let log = Log::default();
    let mut list: KeyedList<&str, WidgetId> = KeyedList::new(&v.scope);
    let mut show = |tree: &mut WidgetTree, page, items: &[&'static str]| {
        let log = log.clone();
        list.set_items(
            tree,
            page,
            items,
            |item| *item,
            move |tree, scope, parent, item, _| {
                let id = draggable(tree, parent.unwrap(), item, &log);
                scope.own_in(tree, id).unwrap();
                id
            },
            |_, _, _| {},
        );
        layout(tree);
    };
    show(&mut v.tree, v.page, &["x", "y"]);
    let row = v.tree.children(v.page)[0];
    let mut hand = Hand::new(true);
    let at = center(&v.tree, row);
    hand.down(&mut v.tree, at);
    hand.moved(&mut v.tree, [at[0] + 30.0, at[1]]);
    show(&mut v.tree, v.page, &["y", "x"]);
    hand.moved(&mut v.tree, [at[0] + 40.0, at[1]]);
    assert_eq!(*log.borrow(), ["x:Started", "x:Moved"]);
    show(&mut v.tree, v.page, &["y"]);
    hand.moved(&mut v.tree, at);
    show(&mut v.tree, v.page, &["x", "y"]);
    hand.moved(&mut v.tree, [at[0] + 50.0, at[1]]);
    hand.up(&mut v.tree, at);
    assert_eq!(*log.borrow(), ["x:Started", "x:Moved"], "ni la fila nueva");
}

#[test]
fn p056_slider_keeps_the_value_it_had_when_hidden() {
    let _lock = lock();
    let mut v = view();
    let value = Signal::new(0.0_f32);
    {
        let mut ui = UiContext::new(&mut v.tree, &v.scope, v.page).unwrap();
        let _ = ui::view!(ui => Column {
            key: "raiz",
            Slider { key: "s", label: "Nivel", value: bind(value), min: 0.0, max: 100.0, step: 1.0 }
        });
    }
    v.drain();
    for touch in [false, true] {
        let mut hand = Hand::new(touch);
        let mut slider = v.page;
        while let Some(child) = v.tree.children(slider).first() {
            slider = *child;
        }
        let at = center(&v.tree, slider);
        let at = [40.0_f32.max(at[0]), at[1]];
        hand.down(&mut v.tree, at);
        hand.moved(&mut v.tree, [at[0] + 20.0, at[1]]);
        hand.moved(&mut v.tree, [at[0] + 30.0, at[1]]);
        let held = value.get();
        assert!(held > 0.0, "precondición: el arrastre mueve el control");
        let mut style = v.tree.style(v.page).clone();
        style.display = engine::taffy::Display::None;
        v.tree.set_style(v.page, style.clone());
        hand.moved(&mut v.tree, [at[0] + 80.0, at[1]]);
        hand.up(&mut v.tree, [at[0] + 90.0, at[1]]);
        assert_eq!(value.get(), held, "ni avanza ni se revierte");
        style.display = engine::taffy::Display::Flex;
        v.tree.set_style(v.page, style);
        layout(&mut v.tree);
        hand.moved(&mut v.tree, [at[0] + 80.0, at[1]]);
        assert_eq!(value.get(), held, "reaparecer no reanuda");
        value.set(0.0);
        v.drain();
    }
}

// -------------------------------------------------------------- Hot Reload

#[cfg(debug_assertions)]
mod hot {
    use super::*;

    struct Model {
        visible: Signal<bool>,
        text: Signal<String>,
    }

    fn ir(color: &str, order: [&str; 2]) -> String {
        let part = |name: &str| match name {
            "campo" => format!(
                r##"TextField {{ key: "campo", text: bind(model.text), background: "{color}", padding: 4 }}"##
            ),
            other => format!(r##"Text {{ key: "{other}", text: "Pie" }}"##),
        };
        let mut body = order.map(part).join("\n");
        body += r##" if model.visible { TextField { key: "dentro", placeholder: "Dentro" } }"##;
        let source = format!(r##"Column {{ key: "raiz" {body} }}"##);
        ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
    }

    struct Rig {
        v: View,
        model: Arc<Model>,
        view_id: String,
        hand: Hand,
    }

    fn rig() -> Rig {
        let model = Arc::new(Model {
            visible: Signal::new(true),
            text: Signal::new("palabras sueltas".to_string()),
        });
        let mut v = view();
        {
            let mut ui = UiContext::new(&mut v.tree, &v.scope, v.page).unwrap();
            let _ = ui::view!(ui => Column {
                key: "raiz",
                TextField { key: "campo", text: bind(model.text), background: "#101010", padding: 4 }
                Text { key: "pie", text: "Pie" }
                if model.visible {
                    TextField { key: "dentro", placeholder: "Dentro" }
                }
            });
        }
        let view_id = ui::hot::last_registered_view_id().expect("vista registrada");
        let mut rig = Rig {
            v,
            model,
            view_id,
            hand: Hand::new(false),
        };
        rig.apply(&ir("#101010", ["campo", "pie"]));
        rig.fill();
        rig
    }

    impl Rig {
        fn apply(&mut self, ir: &str) {
            ui::hot::apply(&mut self.v.tree, &self.view_id, ir).expect("IR aplicable");
            self.v.drain();
        }
        fn field(&self, key: &str) -> Rc<RefCell<ui::controls::text_field::TextFieldHandle>> {
            match ui::hot::editor_handle_for_test(&self.view_id, key).expect("editor") {
                ui::hot::EditorHandle::TextField(handle) => handle,
                ui::hot::EditorHandle::TextArea(_) => unreachable!(),
            }
        }
        fn fill(&mut self) {
            let field = self.field("dentro");
            field
                .borrow_mut()
                .set_value(&mut self.v.tree, "palabras sueltas");
            self.v.drain();
        }
        /// Empieza a seleccionar con el ratón en `key`. Devuelve el origen.
        fn select(&mut self, key: &str) -> [f32; 2] {
            let id = self.field(key).borrow().id();
            let mid = center(&self.v.tree, id);
            let left = mid[0] - self.v.tree.layout(id).unwrap().size.width / 2.0;
            let at = [left + 10.0, mid[1]];
            self.hand.down(&mut self.v.tree, at);
            self.hand.moved(&mut self.v.tree, [at[0] + 20.0, at[1]]);
            self.hand.moved(&mut self.v.tree, [at[0] + 40.0, at[1]]);
            assert!(self.selection(key).is_some(), "precondición: selecciona");
            at
        }
        fn selection(&self, key: &str) -> Option<(usize, usize)> {
            self.field(key).borrow().selection()
        }
        fn go_on(&mut self, at: [f32; 2]) {
            self.hand.moved(&mut self.v.tree, [at[0] + 70.0, at[1]]);
            self.hand.up(&mut self.v.tree, [at[0] + 80.0, at[1]]);
        }
    }

    #[test]
    fn p056_hot_visual_change_keeps_the_selection_drag() {
        let _lock = lock();
        let mut t = rig();
        let at = t.select("campo");
        let before = t.selection("campo");
        t.apply(&ir("#202020", ["campo", "pie"]));
        t.go_on(at);
        assert_ne!(t.selection("campo"), before, "el arrastre sigue");
        t.v.scope.dismount(&mut t.v.tree);
    }

    #[test]
    fn p056_hot_reordering_keeps_the_selection_drag() {
        let _lock = lock();
        let mut t = rig();
        let at = t.select("campo");
        let id = t.field("campo").borrow().id();
        t.apply(&ir("#101010", ["pie", "campo"]));
        assert_eq!(
            t.field("campo").borrow().id(),
            id,
            "precondición: se conserva"
        );
        let before = t.selection("campo");
        t.go_on(at);
        assert_ne!(t.selection("campo"), before);
        t.v.scope.dismount(&mut t.v.tree);
    }

    /// El editor reconstruido con la misma clave es otra instancia.
    #[test]
    fn p056_hot_rebuilt_editor_does_not_inherit_the_drag() {
        let _lock = lock();
        let mut t = rig();
        let at = t.select("dentro");
        let old = t.field("dentro").borrow().id();
        t.model.visible.set(false);
        t.v.drain();
        t.model.visible.set(true);
        t.v.drain();
        assert_ne!(t.field("dentro").borrow().id(), old);
        t.fill();
        let before = t.selection("dentro");
        t.go_on(at);
        assert_eq!(t.selection("dentro"), before);
        t.v.scope.dismount(&mut t.v.tree);
    }

    #[test]
    fn p056_hot_false_condition_drops_the_drag() {
        let _lock = lock();
        let mut t = rig();
        let at = t.select("dentro");
        let model = t.model.text.get();
        t.model.visible.set(false);
        t.v.drain();
        t.apply(&ir("#202020", ["campo", "pie"]));
        t.go_on(at);
        assert_eq!(t.model.text.get(), model);
        assert_eq!(t.selection("campo"), None, "otro editor no lo recibe");
        t.v.scope.dismount(&mut t.v.tree);
    }
}
