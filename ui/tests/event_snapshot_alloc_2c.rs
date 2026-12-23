//! Ronda 2C, paso 1A: medición del snapshot `text.to_owned()` en los
//! emisores con árbol.
//!
//! Este archivo es SOLO medición. Mide bytes asignados durante un único
//! evento en tres configuraciones del mismo editor/texto:
//!
//! (a) sin handler con árbol (solo el callback clásico no-op),
//! (b) tras agregar y quitar el handler con árbol,
//! (c) con un handler con árbol no-op.
//!
//! Contrato esperado tras el fix: el snapshot del texto (proporcional a
//! `len(texto)`) existe en (c) y NO en (a)/(b), de modo que
//! `bytes(c) - bytes(a) >= 0.9 * len` y `bytes(c) - bytes(b) >= 0.9 * len`.
//! Hoy se espera que FALLE porque el snapshot se copia en las tres
//! configuraciones.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::controls::text_area::TextAreaHandle;
use ui::controls::text_field::TextFieldHandle;
use ui::{ContextStore, Scope, UiContext};

// ---------------------------------------------------------------------------
// Contador de asignaciones
// ---------------------------------------------------------------------------

static MEASURING: AtomicBool = AtomicBool::new(false);
static BYTES: AtomicU64 = AtomicU64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);

struct CountingAlloc;

fn record(size: usize) {
    if MEASURING.load(Ordering::Relaxed) {
        BYTES.fetch_add(size as u64, Ordering::Relaxed);
        ALLOCS.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Serializa los cuerpos de test: los contadores son globales al binario.
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
struct Metrics {
    bytes: u64,
    allocs: u64,
}

fn measure<R>(f: impl FnOnce() -> R) -> Metrics {
    BYTES.store(0, Ordering::Relaxed);
    ALLOCS.store(0, Ordering::Relaxed);
    MEASURING.store(true, Ordering::Relaxed);
    let out = f();
    MEASURING.store(false, Ordering::Relaxed);
    // Soltar el resultado fuera de la ventana (por si materializa memoria).
    drop(out);
    Metrics {
        bytes: BYTES.load(Ordering::Relaxed),
        allocs: ALLOCS.load(Ordering::Relaxed),
    }
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

// ---------------------------------------------------------------------------
// Utilidades de montaje / eventos (solo API pública)
// ---------------------------------------------------------------------------

fn ui_root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn mount_tf(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    root: WidgetId,
    text: &str,
) -> TextFieldHandle {
    let mut cx = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    cx.text_field()
        .value(text.to_owned())
        .on_change(|_| {})
        .on_submit(|_| {})
        .mount()
        .expect("montaje válido")
}

fn mount_ta(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    root: WidgetId,
    text: &str,
) -> TextAreaHandle {
    let mut cx = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    cx.text_area()
        .value(text.to_owned())
        .on_change(|_| {})
        .mount()
        .expect("montaje válido")
}

fn press_enter(tree: &mut WidgetTree, id: WidgetId) {
    let enter = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(tree.invoke_on_key(id, &enter), "Enter debe consumirse");
}

const BIG_LEN: usize = 256 * 1024;

fn big_text() -> String {
    "x".repeat(BIG_LEN)
}

fn threshold(len: usize) -> u64 {
    (len as u64) * 9 / 10
}

#[allow(clippy::too_many_arguments)]
fn report_and_assert(route: &str, len: usize, a: Metrics, b: Metrics, c: Metrics) {
    let delta_c_a = c.bytes.saturating_sub(a.bytes);
    let delta_c_b = c.bytes.saturating_sub(b.bytes);
    println!(
        "[{route}] len={len} a=(bytes={} allocs={}) b=(bytes={} allocs={}) c=(bytes={} allocs={}) delta_c_a={delta_c_a} delta_c_b={delta_c_b} threshold={}",
        a.bytes,
        a.allocs,
        b.bytes,
        b.allocs,
        c.bytes,
        c.allocs,
        threshold(len)
    );
    assert!(
        delta_c_a >= threshold(len),
        "[{route}] bytes(c) - bytes(a) = {delta_c_a} < 0.9*len = {}: el snapshot se copia sin handler con árbol",
        threshold(len)
    );
    assert!(
        delta_c_b >= threshold(len),
        "[{route}] bytes(c) - bytes(b) = {delta_c_b} < 0.9*len = {}: el snapshot se copia tras quitar el handler con árbol",
        threshold(len)
    );
}

// ---------------------------------------------------------------------------
// Rutas
// ---------------------------------------------------------------------------

#[test]
fn event_snapshot_alloc_2c_textfield_change() {
    let _guard = lock();
    let text = big_text();
    let target = format!("{text}a");

    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let mut handle = mount_tf(&mut tree, &scope, &store, root, &text);
    let id = handle.id();

    // Calentamiento fuera de la ventana.
    handle.set_value(&mut tree, &target);
    handle.set_value(&mut tree, &text);

    let a = measure(|| handle.set_value(&mut tree, &target));
    handle.set_value(&mut tree, &text);

    let calls_b = Rc::new(Cell::new(0usize));
    {
        let calls = Rc::clone(&calls_b);
        handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text| {
            calls.set(calls.get() + 1);
        })));
    }
    handle.set_on_change_with_tree(None);
    let b = measure(|| handle.set_value(&mut tree, &target));
    assert_eq!(calls_b.get(), 0, "el handler quitado no debe correr en (b)");
    handle.set_value(&mut tree, &text);

    let calls_c = Rc::new(Cell::new(0usize));
    {
        let calls = Rc::clone(&calls_c);
        handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text| {
            calls.set(calls.get() + 1);
        })));
    }
    let c = measure(|| handle.set_value(&mut tree, &target));
    assert_eq!(calls_c.get(), 1, "el handler con árbol debe correr en (c)");

    report_and_assert("textfield_change", text.len(), a, b, c);
    assert_eq!(
        handle.value(&tree),
        target,
        "el evento debe reemplazar el valor"
    );
    assert!(tree.contains(id), "el editor sigue vivo");
}

#[test]
fn event_snapshot_alloc_2c_textfield_submit() {
    let _guard = lock();
    let text = big_text();

    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = mount_tf(&mut tree, &scope, &store, root, &text);
    let id = handle.id();

    // Calentamiento fuera de la ventana.
    press_enter(&mut tree, id);

    let a = measure(|| press_enter(&mut tree, id));

    let calls_b = Rc::new(Cell::new(0usize));
    {
        let calls = Rc::clone(&calls_b);
        handle.set_on_submit_with_tree(Some(Box::new(move |_tree, _text| {
            calls.set(calls.get() + 1);
        })));
    }
    handle.set_on_submit_with_tree(None);
    let b = measure(|| press_enter(&mut tree, id));
    assert_eq!(calls_b.get(), 0, "el handler quitado no debe correr en (b)");

    let calls_c = Rc::new(Cell::new(0usize));
    {
        let calls = Rc::clone(&calls_c);
        handle.set_on_submit_with_tree(Some(Box::new(move |_tree, _text| {
            calls.set(calls.get() + 1);
        })));
    }
    let c = measure(|| press_enter(&mut tree, id));
    assert_eq!(calls_c.get(), 1, "el handler con árbol debe correr en (c)");

    report_and_assert("textfield_submit", text.len(), a, b, c);
    assert_eq!(handle.value(&tree), text, "Submit no altera el valor");
    assert!(tree.contains(id), "el editor sigue vivo");
}

#[test]
fn event_snapshot_alloc_2c_textarea_change() {
    let _guard = lock();
    let text = big_text();
    let target = format!("{text}a");

    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = mount_ta(&mut tree, &scope, &store, root, &text);
    let id = handle.id();

    // Calentamiento fuera de la ventana.
    handle.set_value(&mut tree, &target);
    handle.set_value(&mut tree, &text);

    let a = measure(|| handle.set_value(&mut tree, &target));
    handle.set_value(&mut tree, &text);

    let calls_b = Rc::new(Cell::new(0usize));
    {
        let calls = Rc::clone(&calls_b);
        handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text| {
            calls.set(calls.get() + 1);
        })));
    }
    handle.set_on_change_with_tree(None);
    let b = measure(|| handle.set_value(&mut tree, &target));
    assert_eq!(calls_b.get(), 0, "el handler quitado no debe correr en (b)");
    handle.set_value(&mut tree, &text);

    let calls_c = Rc::new(Cell::new(0usize));
    {
        let calls = Rc::clone(&calls_c);
        handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text| {
            calls.set(calls.get() + 1);
        })));
    }
    let c = measure(|| handle.set_value(&mut tree, &target));
    assert_eq!(calls_c.get(), 1, "el handler con árbol debe correr en (c)");

    report_and_assert("textarea_change", text.len(), a, b, c);
    assert_eq!(
        handle.value(&tree),
        target,
        "el evento debe reemplazar el valor"
    );
    assert!(tree.contains(id), "el editor sigue vivo");
}
