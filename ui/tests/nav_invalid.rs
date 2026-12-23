//! P055: una navegación hacia una ruta que no existe no toca la página actual.
//!
//! Ejecuta la app real (`ui::app::config`) sin ventana, como `nav_focus`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::error::PersistError;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::state::persistence::{file_codec, persist_fallible_with_options};
use engine::state::{
    Admission, ExecutorInstallError, PersistOptions, PoolConfig, Resource, Signal, StateRuntime,
    Store, TaskOptions, default_executor, install_default_executor,
};
use engine::taffy::{Display, prelude::Size};
use engine::tree::WidgetTree;
use ui::Scope;
use ui::controls::text_field::TextFieldHandle;
use ui::nav::Navigator;

type Hooks = Rc<RefCell<HashMap<String, Box<dyn FnOnce()>>>>;

/// App con las rutas `a`, `b` y `c`, cada una con un editor, y sus registros.
struct App {
    tree: WidgetTree,
    config: EngineConfig,
    nav: Navigator,
    log: Rc<RefCell<Vec<String>>>,
    editors: Rc<RefCell<HashMap<String, Rc<TextFieldHandle>>>>,
    scopes: Rc<RefCell<HashMap<String, Scope>>>,
    /// Se ejecutan una vez: `blur:a`, `limpia:a`, `monta:a`.
    hooks: Hooks,
}

fn app(start: &str) -> App {
    let nav = Navigator::new();
    let log = Rc::new(RefCell::new(Vec::new()));
    let editors = Rc::new(RefCell::new(HashMap::new()));
    let scopes = Rc::new(RefCell::new(HashMap::new()));
    let hooks: Hooks = Rc::default();
    for name in ["a", "b", "c"] {
        let (log, editors, scopes, hooks) =
            (log.clone(), editors.clone(), scopes.clone(), hooks.clone());
        nav.route(name, move |ui, params| {
            let note = {
                let (log, hooks) = (log.clone(), hooks.clone());
                move |event: String| {
                    log.borrow_mut().push(event.clone());
                    let hook = hooks.borrow_mut().remove(&event);
                    if let Some(hook) = hook {
                        hook();
                    }
                }
            };
            let cleanup = note.clone();
            ui.scope()
                .on_cleanup(move || cleanup(format!("limpia:{name}")));
            scopes
                .borrow_mut()
                .insert(name.to_string(), ui.scope().clone());
            let value = format!("{name}{params}");
            let field = ui.text_field().value(&value).height(40.0).mount().unwrap();
            let blur = note.clone();
            let _ = ui.tree_mut().add_blur_listener(
                field.id(),
                Box::new(move |_, _| blur(format!("blur:{name}"))),
            );
            editors
                .borrow_mut()
                .insert(name.to_string(), Rc::new(field));
            note(format!("monta:{name}"));
        });
    }
    nav.start(start);
    let mut config = ui::app::config(ui::app::App::new("nav-invalid").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut app = App {
        tree,
        config,
        nav,
        log,
        editors,
        scopes,
        hooks,
    };
    app.frame();
    app.take();
    app
}

impl App {
    fn frame(&mut self) -> bool {
        let again = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let root = self.tree.root().unwrap();
        self.tree.compute_layout(
            root,
            Size {
                width: 360.0,
                height: 640.0,
            },
        );
        again
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
    fn stack(&self) -> Vec<String> {
        self.nav.stack().get()
    }
    fn editor(&self, name: &str) -> Rc<TextFieldHandle> {
        self.editors.borrow()[name].clone()
    }
    fn hook(&self, event: &str, hook: impl FnOnce() + 'static) {
        self.hooks.borrow_mut().insert(event.into(), Box::new(hook));
    }
    fn push_all(&mut self, names: &[&str]) {
        for name in names {
            self.nav.push(*name);
        }
        self.frame();
        self.take();
    }
    /// Enfoca, escribe y selecciona en el editor de `name`.
    fn edit(&mut self, name: &str) {
        let editor = self.editor(name);
        self.tree.set_focus(Some(editor.id()));
        for ch in ['x', 'y', 'z'] {
            route_key(
                &mut self.tree,
                &KeyInfo {
                    key: EngineKey::Character(ch),
                    text: Some(ch),
                    modifiers: KeyModifiers::default(),
                },
            );
        }
        editor.set_selection(&mut self.tree, 0, 2);
        self.frame();
        self.take();
    }
    /// Todo lo observable de la página de `name` y del árbol.
    fn state(&self, name: &str) -> impl PartialEq + std::fmt::Debug + use<> {
        let editor = self.editor(name);
        (
            (
                self.stack(),
                self.nav.current(),
                self.scopes.borrow()[name].disposed(),
                self.tree.contains(editor.id()),
            ),
            (
                editor.value(&self.tree),
                editor.selection(),
                self.tree.focused(),
                self.tree.ime_active(),
            ),
            (
                self.tree.active_view_transition().is_some(),
                self.tree.revision(),
            ),
        )
    }
    /// `replace` inexistente: nada cambia ni se ejecuta código de la app.
    fn assert_replace_ignored(&mut self, name: &str) {
        let before = self.state(name);
        self.nav.replace("no-existe");
        assert!(!self.frame(), "no pide otro frame");
        assert_eq!(self.state(name), before);
        assert_eq!(self.take(), [""; 0]);
        assert!(!self.nav.pop() || self.stack().len() > 1);
    }
}

#[test]
fn p055_a_invalid_replace_keeps_the_root_page() {
    let mut t = app("a");
    t.edit("a");
    t.assert_replace_ignored("a");
    assert_eq!(t.editor("a").value(&t.tree), "axyz");
    assert_eq!(t.stack(), ["a"]);
}

#[test]
fn p055_b_invalid_replace_keeps_the_top_of_a_stack() {
    let mut t = app("a");
    t.push_all(&["b", "c"]);
    t.edit("c");
    let before = t.state("c");
    t.nav.replace("no-existe");
    t.frame();
    assert_eq!(t.state("c"), before);
    assert_eq!(t.stack(), ["a", "b", "c"]);
    let covered = t.scopes.borrow()["b"].disposed();
    assert!(!covered);
    // La página de abajo sigue tapada.
    let mut id = Some(t.editor("b").id());
    let mut hidden = false;
    while let Some(widget) = id {
        hidden |= t.tree.style(widget).display == Display::None;
        id = t.tree.parent(widget);
    }
    assert!(hidden);
}

const SECRET: &str = "QA_SECRET_P055";

/// Persistencia, suscripciones y tareas de la página siguen igual.
#[test]
fn p055_c_invalid_replace_keeps_scope_resources() {
    let mut t = app("a");
    let scope = t.scopes.borrow()["a"].clone();

    let path = std::env::temp_dir().join(format!("nav_invalid_{}", std::process::id()));
    std::fs::write(&path, "inicial").unwrap();
    let codec = file_codec(
        &path,
        |v: &String| Ok(v.clone().into_bytes()),
        |bytes| String::from_utf8(bytes.to_vec()).map_err(|_| PersistError::corrupt("utf8")),
    );
    let store = Store::new(String::new());
    let never = PersistOptions {
        debounce: Duration::from_secs(3600),
    };
    scope.own_persist(persist_fallible_with_options(&store, codec, None, never));
    store.update(|value| *value = SECRET.to_string());

    let signal = Signal::new(0);
    let (tx, rx) = mpsc::channel();
    scope.own_subscription(signal.subscribe(move |v: &i32| tx.send(*v).unwrap()));

    match install_default_executor(PoolConfig {
        workers: 1,
        queue_capacity: 4,
        legacy_threads: 0,
    }) {
        Ok(()) | Err(ExecutorInstallError::AlreadyInstalled) => {}
        Err(other) => panic!("{other:?}"),
    }
    let session = default_executor().unwrap().open_session();
    let resource = Resource::<u32, String>::new();
    let (started_tx, started) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = cancelled.clone();
    let (done_tx, done) = mpsc::channel::<()>();
    let task = match resource.load_cancellable_in(&session, TaskOptions::default(), move |token| {
        started_tx.send(()).unwrap();
        let _ = release_rx.recv();
        seen.store(token.is_cancelled(), std::sync::atomic::Ordering::SeqCst);
        done_tx.send(()).unwrap();
        Ok(1)
    }) {
        Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
        Admission::Rejected(reason) => panic!("{reason:?}"),
    };
    assert!(scope.own_task(task));
    started.recv_timeout(Duration::from_secs(5)).unwrap();

    let stats = format!("{:?}", scope.stats());
    t.assert_replace_ignored("a");
    assert_eq!(format!("{:?}", scope.stats()), stats);
    assert_eq!(signal.subscriber_count(), 1);
    signal.set(7);
    StateRuntime::new().drain();
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [7]);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "inicial",
        "el intento inválido no guarda"
    );
    release.send(()).unwrap();
    done.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!cancelled.load(std::sync::atomic::Ordering::SeqCst));

    // Control: un `replace` válido sí desmonta y guarda.
    t.nav.replace("b");
    t.frame();
    assert_eq!(t.take(), ["limpia:a", "monta:b"]);
    assert_eq!(signal.subscriber_count(), 0);
    drop(t);
    let _ = engine::state::persistence::flush_with_timeout(Duration::from_secs(5));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SECRET);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn p055_d_invalid_replace_keeps_focus_selection_and_keyboard() {
    let mut t = app("a");
    t.edit("a");
    let id = t.editor("a").id();
    let keyboard = t.tree.ime_active();
    assert_eq!(keyboard, Some(id));
    t.assert_replace_ignored("a");
    assert_eq!(t.tree.focused(), Some(id));
    assert_eq!(t.tree.ime_active(), Some(id));
    assert_eq!(t.editor("a").selection(), Some((0, 2)));
}

#[test]
fn p055_e_invalid_replace_from_callbacks() {
    for event in ["blur:a", "limpia:b", "monta:b"] {
        let mut t = app("a");
        let nav = t.nav.clone();
        t.hook(event, move || nav.replace("no-existe"));
        let expected: &[&str] = match event {
            "blur:a" => {
                t.edit("a");
                t.nav.push("b");
                &["a", "b"]
            }
            "limpia:b" => {
                t.hooks.borrow_mut().remove("monta:b");
                t.push_all(&["b"]);
                assert!(t.nav.pop());
                &["a"]
            }
            _ => {
                t.nav.push("b");
                &["a", "b"]
            }
        };
        t.frame();
        assert_eq!(t.stack(), expected, "{event}");
        let top = *expected.last().unwrap();
        assert!(!t.scopes.borrow()[top].disposed(), "{event}");
        assert!(!t.take().contains(&format!("limpia:{top}")), "{event}");
        t.nav.push("c");
        t.frame();
        assert_eq!(t.nav.current().as_deref(), Some("c"), "{event}");
    }
}

#[test]
fn p055_e2_invalid_replace_with_transitions() {
    let mut t = app("a");
    t.nav.transition(200.0);
    t.edit("a");
    // Sin transición vacía.
    t.assert_replace_ignored("a");
    assert!(t.tree.active_view_transition().is_none());
    // Durante una transición en curso, sin interrumpirla.
    t.nav.push("b");
    t.frame();
    let running = t.tree.active_view_transition();
    assert!(running.is_some());
    t.take();
    t.nav.replace("no-existe");
    t.frame();
    assert_eq!(t.tree.active_view_transition(), running);
    assert_eq!(t.stack(), ["a", "b"]);
    assert_eq!(t.take(), [""; 0]);
}

#[test]
fn p055_f_valid_operations_after_an_invalid_one() {
    let mut t = app("a");
    t.nav.replace("no-existe");
    t.nav.push("b");
    t.nav.replace("tampoco");
    t.nav.replace("c");
    t.nav.push("no-existe");
    t.frame();
    assert_eq!(t.stack(), ["a", "c"]);
    assert_eq!(t.take(), ["monta:b", "limpia:b", "monta:c"]);
    assert!(t.nav.pop());
    t.nav.replace("no-existe");
    t.frame();
    assert_eq!(t.stack(), ["a"]);
    // `replacing` no quedó activo: en la raíz `pop` sigue devolviendo `false`.
    assert!(!t.nav.pop());
}

/// `push` a una ruta ausente ya conservaba la página; tampoco anima.
#[test]
fn p055_g_invalid_push_is_a_no_op_without_transition() {
    let mut t = app("a");
    t.nav.transition(200.0);
    t.edit("a");
    let before = t.state("a");
    t.nav.push_with("no-existe", SECRET);
    t.frame();
    assert_eq!(t.state("a"), before);
    assert_eq!(t.take(), [""; 0]);
}

/// Los suscriptores de la pila no reciben un cambio que no ocurrió.
#[test]
fn p055_h_invalid_navigation_does_not_notify_the_stack() {
    let mut t = app("a");
    while StateRuntime::new().drain() {}
    let (tx, rx) = mpsc::channel();
    let _sub = t.nav.stack().subscribe(move |_| tx.send(()).unwrap());
    t.nav.replace("no-existe");
    t.frame();
    StateRuntime::new().drain();
    assert_eq!(rx.try_iter().count(), 0);
    t.nav.replace("b");
    t.frame();
    StateRuntime::new().drain();
    assert_eq!(rx.try_iter().count(), 1);
}

#[test]
fn p055_i_missing_start_route_then_a_valid_one() {
    let mut t = app("no-existe");
    assert_eq!(t.stack(), [""; 0]);
    t.nav.replace("tampoco");
    t.frame();
    assert_eq!(t.stack(), [""; 0]);
    t.nav.replace("b");
    t.frame();
    assert_eq!(t.stack(), ["b"]);
}

#[test]
fn p055_j_thousand_invalid_replaces_leave_no_trace() {
    let mut t = app("a");
    t.edit("a");
    let (widgets, before) = (t.tree.len(), t.state("a"));
    for _ in 0..1000 {
        t.nav.replace("no-existe");
        t.frame();
    }
    assert_eq!(t.tree.len(), widgets);
    assert_eq!(t.state("a"), before);
    assert_eq!(t.take(), [""; 0]);
}

/// La app se desmonta dentro de un callback con un `replace` válido en cola: la
/// cola no monta páginas sobre un árbol muerto.
#[test]
fn p055_k_app_unmounted_before_a_queued_replace() {
    let mut t = app("a");
    t.push_all(&["b"]);
    let mounts = Rc::new(Cell::new(0));
    t.nav.replace("c");
    t.tree.clear();
    let root = t
        .tree
        .create_widget(None, Default::default(), engine::tree::Paint::None);
    let m = mounts.clone();
    t.hook("monta:c", move || m.set(m.get() + 1));
    t.config.on_frame.as_mut().unwrap()(&mut t.tree, FrameInfo::default());
    assert_eq!(mounts.get(), 0);
    assert_eq!(t.tree.children(root).len(), 0);
}
