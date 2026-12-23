//! P009: el desmontaje de un `Scope` o de una página conserva los cambios
//! confirmados de las persistencias que posee, sin bloquear el hilo UI.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use engine::config::FrameInfo;
use engine::error::PersistError;
use engine::state::persistence::{
    ErrorHook, FallibleCodec, FlushStatus, discard_failed_orphans, file_codec, flush_status,
    flush_with_timeout, persist_fallible_with_options,
};
use engine::state::{PersistHandle, PersistOptions, Signal, StateRuntime, Store};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};
use ui::nav::Navigator;
use ui::scope::{PersistOnDismount, Scope};

/// El worker y el hub son globales del proceso.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

/// Debounce que jamás vence en un test: solo el desmontaje o un flush guardan.
const NEVER: PersistOptions = PersistOptions {
    debounce: Duration::from_secs(3600),
};
const LONG: Duration = Duration::from_secs(30);

fn temp_file(label: &str, content: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "persist_scope_{label}_{}_{}",
        std::process::id(),
        nanos.as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("estado");
    fs::write(&path, content).unwrap();
    path
}

fn codec(path: &Path) -> FallibleCodec<u32> {
    file_codec(
        path,
        |v: &u32| Ok(v.to_string().into_bytes()),
        |bytes| {
            std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| PersistError::corrupt("no numérico"))
        },
    )
}

fn open(path: &Path) -> (Store<u32>, PersistHandle) {
    let store = Store::new(0);
    let handle = persist_fallible_with_options(&store, codec(path), None, NEVER);
    (store, handle)
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn bound_scope() -> (WidgetTree, Scope) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    scope.own_in(&tree, root).unwrap();
    (tree, scope)
}

/// App real con navegador: cada página "editor" conecta el MISMO archivo.
struct NavApp {
    config: engine::EngineConfig,
    tree: WidgetTree,
    nav: Navigator,
    /// Stores de cada apertura de la página, en orden.
    opened: Rc<RefCell<Vec<Store<u32>>>>,
}

impl NavApp {
    fn new(path: &Path) -> Self {
        let nav = Navigator::new();
        let opened = Rc::new(RefCell::new(Vec::new()));
        let (stores, path) = (Rc::clone(&opened), path.to_path_buf());
        nav.route("inicio", |_, _| {});
        nav.route("editor", move |ui, _| {
            let (store, handle) = open(&path);
            ui.scope().own_persist(handle);
            stores.borrow_mut().push(store);
        });
        nav.start("inicio");
        let app = ui::app::App::new("persist").navigator(nav.clone());
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut app = Self {
            config,
            tree,
            nav,
            opened,
        };
        app.frame();
        app
    }

    fn frame(&mut self) {
        let on_frame = self.config.on_frame.as_mut().unwrap();
        let _ = on_frame(&mut self.tree, FrameInfo::default());
    }

    fn store(&self, index: usize) -> Store<u32> {
        self.opened.borrow()[index].clone()
    }
}

#[test]
fn dismount_right_after_dispatch_keeps_the_change() {
    let _serial = serial();
    let path = temp_file("dispatch", "10");
    let runtime = StateRuntime::new();
    while runtime.drain() {}
    let (mut tree, mut scope) = bound_scope();
    let (store, handle) = open(&path);
    scope.own_persist(handle);
    while runtime.drain() {}

    store.dispatch(|v| *v = 42);
    assert!(runtime.has_pending(), "el cambio sigue sin drenar");
    scope.dismount(&mut tree);

    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "42");
}

#[test]
fn dismount_during_debounce_keeps_the_change() {
    let _serial = serial();
    let path = temp_file("debounce", "10");
    let runtime = StateRuntime::new();
    let (mut tree, mut scope) = bound_scope();
    let (store, handle) = open(&path);
    scope.own_persist(handle);
    store.dispatch(|v| *v = 42);
    while runtime.drain() {}
    assert_eq!(flush_status().status, FlushStatus::Pending);
    scope.dismount(&mut tree);
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "42");
}

#[test]
fn parent_dismount_saves_every_subscope() {
    let _serial = serial();
    let (mut tree, mut parent) = bound_scope();
    let files: Vec<_> = (0..4u32)
        .map(|n| {
            let path = temp_file(&format!("child_{n}"), "0");
            let scope = if n == 3 {
                parent.child().child()
            } else {
                parent.child()
            };
            let (store, handle) = open(&path);
            scope.own_persist(handle);
            store.dispatch(|v| *v = 100 + n);
            path
        })
        .collect();
    parent.dismount(&mut tree);
    assert!(flush_with_timeout(LONG).is_completed());
    for (n, path) in files.iter().enumerate() {
        assert_eq!(read(path), (100 + n).to_string());
    }
}

#[test]
fn navigation_pop_keeps_the_change() {
    let _serial = serial();
    let path = temp_file("pop", "10");
    let mut app = NavApp::new(&path);
    app.nav.push("editor");
    app.frame();
    assert_eq!(app.store(0).get(), 10);
    app.store(0).dispatch(|v| *v = 42);
    assert!(app.nav.pop());
    app.frame();
    assert_eq!(app.nav.current().as_deref(), Some("inicio"));
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "42");
}

/// `replace` desmonta y monta en el mismo frame: la página nueva abre el
/// archivo antes de que el worker haya podido escribir.
#[test]
fn navigation_replace_reopens_the_same_file_with_the_last_state() {
    let _serial = serial();
    let path = temp_file("replace", "10");
    let mut app = NavApp::new(&path);
    app.nav.push("editor");
    app.frame();
    for round in 0..20u32 {
        let store = app.store(round as usize);
        store.dispatch(|v| *v += 1);
        app.nav.replace("editor");
        app.frame();
        assert_eq!(app.store(round as usize + 1).get(), 11 + round);
    }
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "30");
    app.nav.replace("inicio");
    app.frame();
    assert!(flush_with_timeout(LONG).is_completed());
}

/// Escritura detenida por el test: avisa al entrar y espera permiso. Que el
/// hilo UI avance con la puerta cerrada prueba que no espera al disco.
struct Gate {
    entered: mpsc::Receiver<u32>,
    release: mpsc::Sender<()>,
}

fn gated_codec(path: &Path) -> (FallibleCodec<u32>, Gate) {
    let (entered_tx, entered) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let FallibleCodec { load, save } = codec(path);
    let codec = FallibleCodec {
        load,
        save: Box::new(move |v: &u32| {
            let _ = entered_tx.send(*v);
            // Puerta destruida = abierta.
            let _ = gate.lock().unwrap().recv();
            save(v)
        }),
    };
    (codec, Gate { entered, release })
}

/// Desmontar con una escritura activa no la espera, conserva el estado más
/// nuevo y permite reabrir el archivo en el acto.
#[test]
fn dismount_during_active_write_does_not_wait_for_it() {
    let _serial = serial();
    let path = temp_file("active", "10");
    let (mut tree, mut scope) = bound_scope();
    let store = Store::new(0);
    let (codec, gate) = gated_codec(&path);
    scope.own_persist(persist_fallible_with_options(&store, codec, None, NEVER));
    store.dispatch(|v| *v = 41);
    assert_eq!(
        flush_with_timeout(Duration::ZERO).status,
        FlushStatus::TimedOut
    );
    assert_eq!(gate.entered.recv().unwrap(), 41);
    store.dispatch(|v| *v = 42);

    // La escritura de 41 sigue detenida en todo este bloque.
    scope.dismount(&mut tree);
    let report = flush_status();
    assert_eq!(report.status, FlushStatus::Pending);
    assert_eq!((report.pending, report.orphaned), (1, 1));
    let (reopened, mut handle) = open(&path);
    assert_eq!(reopened.get(), 42, "reabre con el último estado confirmado");
    reopened.dispatch(|v| *v = 43);
    assert_eq!(read(&path), "10", "el disco todavía no cambió");

    drop(gate.release);
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "43", "lo atrasado no pisa lo nuevo");
    handle.detach();
}

/// Navegar con el worker ocupado en la escritura lenta de OTRA persistencia.
#[test]
fn navigation_never_waits_for_a_slow_write() {
    let _serial = serial();
    let path = temp_file("nav_slow", "10");
    let other = temp_file("nav_slow_other", "0");
    let (codec, gate) = gated_codec(&other);
    let slow = Store::new(0);
    let mut slow_handle = persist_fallible_with_options(&slow, codec, None, NEVER);
    slow.dispatch(|v| *v = 1);
    let _ = flush_with_timeout(Duration::ZERO);
    gate.entered.recv().unwrap();

    let mut app = NavApp::new(&path);
    for round in 0..10u32 {
        app.nav.push("editor");
        app.frame();
        let store = app.store(round as usize);
        assert_eq!(store.get(), 10 + round);
        store.dispatch(|v| *v += 1);
        assert!(app.nav.pop());
        app.frame();
    }
    assert_eq!(read(&path), "10");
    let report = flush_status();
    assert_eq!(
        report.orphaned, 1,
        "un único huérfano por destino: {report:?}"
    );

    drop(gate.release);
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "20");
    slow_handle.detach();
}

/// Desmontar una pantalla no adelanta el guardado de las demás.
#[test]
fn dismount_does_not_force_unrelated_saves() {
    let _serial = serial();
    let mine = temp_file("mine", "0");
    let foreign = temp_file("foreign", "0");
    let (mut tree, mut scope) = bound_scope();
    let (codec, gate) = gated_codec(&mine);
    let store = Store::new(0);
    scope.own_persist(persist_fallible_with_options(&store, codec, None, NEVER));
    let (foreign_store, mut foreign_handle) = open(&foreign);
    foreign_store.dispatch(|v| *v = 7);
    while StateRuntime::new().drain() {}
    store.dispatch(|v| *v = 1);
    scope.dismount(&mut tree);
    // El guardado propio corre sin flush: solo lo pidió el desmontaje.
    assert_eq!(gate.entered.recv().unwrap(), 1);
    let report = flush_status();
    assert_eq!((report.pending, report.orphaned), (2, 1));
    gate.release.send(()).unwrap();
    while flush_status().orphaned > 0 {
        std::thread::yield_now();
    }
    assert_eq!(read(&mine), "1");
    assert_eq!(read(&foreign), "0", "la ajena conserva su debounce");
    assert_eq!(flush_status().pending, 1);
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&foreign), "7");
    foreign_handle.detach();
}

/// Una escritura que falla con la pantalla ya destruida se reporta, sigue
/// visible, y al reabrir se recupera el estado y se guarda.
#[cfg(unix)]
#[test]
fn failed_write_after_dismount_is_observable_and_recoverable() {
    use std::os::unix::fs::PermissionsExt;
    let _serial = serial();
    let path = temp_file("failed", "10");
    let dir = path.parent().unwrap().to_path_buf();
    let mode = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    let (mut tree, mut scope) = bound_scope();
    let errors = Arc::new(Mutex::new(0));
    let count = Arc::clone(&errors);
    let hook: ErrorHook = Arc::new(move |_| *count.lock().unwrap() += 1);
    let store = Store::new(0);
    scope.own_persist(persist_fallible_with_options(
        &store,
        codec(&path),
        Some(hook),
        NEVER,
    ));
    mode(0o555);
    if fs::write(dir.join("sonda"), "").is_ok() {
        eprintln!("omitido: el usuario actual ignora los permisos (root)");
        return;
    }
    store.dispatch(|v| *v = 42);
    let weak = store.signal().downgrade();
    drop(store);
    scope.dismount(&mut tree);
    let report = flush_with_timeout(LONG);
    assert_eq!(report.status, FlushStatus::WriteFailed);
    assert_eq!((report.failed, report.orphaned), (1, 1));
    assert!(*errors.lock().unwrap() >= 1);
    assert!(weak.upgrade().is_none(), "el fallo no retiene el Store");
    assert_eq!(read(&path), "10");

    let (reopened, handle) = open(&path);
    assert_eq!(reopened.get(), 42, "el cambio fallido no se perdió");
    mode(0o755);
    let scope2 = Scope::new();
    scope2.own_persist(handle);
    let mut scope2 = scope2;
    scope2.bind(&tree).unwrap();
    scope2.dismount(&mut tree);
    let report = flush_with_timeout(LONG);
    assert!(report.is_completed(), "{report:?}");
    assert_eq!(report.orphaned, 0);
    assert_eq!(read(&path), "42");

    // Abandono explícito de un fallo definitivo.
    let (store, mut handle) = open(&path);
    mode(0o555);
    store.dispatch(|v| *v = 99);
    assert!(handle.detach_and_save());
    assert_eq!(flush_with_timeout(LONG).status, FlushStatus::WriteFailed);
    assert_eq!(discard_failed_orphans(), 1);
    mode(0o755);
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "42");
}

/// El descarte sigue disponible: `detach()` y la política del scope.
#[test]
fn discarding_is_an_explicit_choice() {
    let _serial = serial();
    let path = temp_file("discard", "10");
    let (mut tree, mut scope) = bound_scope();
    let (store, handle) = open(&path);
    scope.own_persist_with(handle, PersistOnDismount::Discard);
    store.dispatch(|v| *v = 42);
    while StateRuntime::new().drain() {}
    scope.dismount(&mut tree);

    let (store, mut handle) = open(&path);
    assert_eq!(store.get(), 10, "lo descartado no reaparece al reabrir");
    store.dispatch(|v| *v = 43);
    while StateRuntime::new().drain() {}
    assert!(handle.detach());
    assert!(!handle.detach_and_save(), "ya desconectado");
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "10");
}

/// Registrar una persistencia en un scope ya desmontado también conserva.
#[test]
fn late_registration_on_a_disposed_scope_saves() {
    let _serial = serial();
    let path = temp_file("late", "10");
    let (mut tree, mut scope) = bound_scope();
    scope.dismount(&mut tree);
    let (store, handle) = open(&path);
    store.dispatch(|v| *v = 42);
    scope.own_persist(handle);
    assert!(flush_with_timeout(LONG).is_completed());
    assert_eq!(read(&path), "42");
}

/// Tras desmontar, ni Store ni señal ni suscripción quedan retenidos aunque la
/// escritura siga en curso; al terminar se libera también el estado capturado.
#[test]
fn dismount_releases_store_signal_and_captured_state() {
    #[derive(Clone)]
    struct Payload(u32, #[allow(dead_code)] Arc<()>);
    impl PartialEq for Payload {
        fn eq(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }
    let _serial = serial();
    let alive = Arc::new(());
    let (entered_tx, entered) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let codec = FallibleCodec {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |v: &Payload| {
            entered_tx.send(v.0).unwrap();
            let _ = gate.lock().unwrap().recv();
            Ok(())
        }),
    };
    let (mut tree, mut scope) = bound_scope();
    let store = Store::new(Payload(0, Arc::clone(&alive)));
    let subscribed: Signal<Payload> = store.signal().clone();
    scope.own_persist(persist_fallible_with_options(&store, codec, None, NEVER));
    assert_eq!(subscribed.subscriber_count(), 1);
    store.dispatch(|v| v.0 = 1);
    while StateRuntime::new().drain() {}
    scope.dismount(&mut tree);
    assert_eq!(entered.recv().unwrap(), 1);
    assert_eq!(subscribed.subscriber_count(), 0);
    let weak = store.signal().downgrade();
    drop((store, subscribed));
    assert!(weak.upgrade().is_none(), "la captura no retiene la señal");
    assert_eq!(Arc::strong_count(&alive), 2, "solo queda la captura final");
    release.send(()).unwrap();
    assert!(flush_with_timeout(LONG).is_completed());
    while Arc::strong_count(&alive) > 1 {
        std::thread::yield_now();
    }
}
