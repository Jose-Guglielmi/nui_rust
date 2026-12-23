//! 013-I: reproducciones del foco entre generaciones, escritas solo con API
//! anterior a 013-I para ejecutarse también sobre el motor inicial.
//!
//! Sobre el motor anterior fallan R01, R02, R03 y R06: el editor enfocado
//! vuelve con su texto y su cursor, pero sin foco. R04, R05 y R07 documentan
//! garantías que deben seguir valiendo. Todos los textos son sintéticos.

#![allow(missing_docs)]

use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{StateRuntime, drain_ui};
use engine::tree::{WidgetId, WidgetTree};
use ui::UiContext;
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{Config, RestorationRegistry};

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    static IDS: std::cell::RefCell<Vec<(&'static str, WidgetId)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn ubicar(nombre: &'static str, id: WidgetId) {
    IDS.with(|ids| {
        let mut ids = ids.borrow_mut();
        ids.retain(|(own, _)| *own != nombre);
        ids.push((nombre, id));
    });
}

fn id(nombre: &str) -> WidgetId {
    IDS.with(|ids| {
        ids.borrow()
            .iter()
            .find(|(own, _)| *own == nombre)
            .map(|(_, id)| *id)
            .unwrap_or_else(|| panic!("no se montó {nombre}"))
    })
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
}

impl Gen {
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            let _ = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
            let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        }
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

fn arrancar(
    bytes: Option<&[u8]>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    IDS.with(|ids| ids.borrow_mut().clear());
    let registry = RestorationRegistry::new(Config::new("qa013i").owner("cuenta-1"));
    if let Some(bytes) = bytes {
        registry.load_bytes(bytes).unwrap();
    }
    let mut app = App::new("QA").restoration(registry.clone());
    app = match nav {
        Some(nav) => app.navigator(nav),
        None => app.root(root),
    };
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut g = Gen {
        config,
        tree,
        registry,
    };
    g.frames(3);
    g
}

fn escribir(g: &mut Gen, nombre: &str, texto: &str) {
    let widget = id(nombre);
    for c in texto.chars() {
        let info = KeyInfo {
            key: EngineKey::Character(c),
            text: Some(c),
            modifiers: KeyModifiers::default(),
        };
        assert!(g.tree.invoke_on_key(widget, &info));
    }
    g.frames(1);
}

fn formulario(ui: &mut UiContext<'_>) {
    let nombre = ui::view!(ui => TextField { key: "nombre", text: { String::new() } });
    let nota = ui::view!(ui => TextArea { key: "nota", text: { String::new() } });
    let clave = ui::view!(ui => TextField { key: "clave", text: { String::new() }, secure: true });
    ubicar("nombre", nombre);
    ubicar("nota", nota);
    ubicar("clave", clave);
}

/// Enfoca `nombre`, escribe y pasa a otra generación por bytes.
fn ciclo(nombre: &'static str) -> (Gen, Gen) {
    let mut a = arrancar(None, None, formulario);
    a.tree.set_focus(Some(id(nombre)));
    a.frames(1);
    escribir(&mut a, nombre, "Gómez");
    assert_eq!(a.tree.focused(), Some(id(nombre)), "precondición");
    let bytes = a.registry.save_bytes().unwrap();
    let a_ids = id(nombre);
    let b = arrancar(Some(&bytes), None, formulario);
    let _ = a_ids;
    (a, b)
}

#[test]
fn r01_campo_enfocado_vuelve_con_foco() {
    let _l = lock();
    let (a, b) = ciclo("nombre");
    drop(a);
    assert_eq!(
        b.tree.focused(),
        Some(id("nombre")),
        "R01: el campo vuelve sin foco"
    );
}

#[test]
fn r02_area_enfocada_vuelve_con_foco() {
    let _l = lock();
    let (a, b) = ciclo("nota");
    drop(a);
    assert_eq!(
        b.tree.focused(),
        Some(id("nota")),
        "R02: el área vuelve sin foco"
    );
}

fn paginas() -> Navigator {
    let nav = Navigator::new();
    nav.route("lista", |ui, _| {
        let id = ui::view!(ui => TextField { key: "buscar", text: { String::new() } });
        ubicar("buscar", id);
    });
    nav.route("editar", |ui, _| {
        let id = ui::view!(ui => TextField { key: "nombre", text: { String::new() } });
        ubicar("nombre", id);
    });
    nav.start("lista");
    nav
}

#[test]
fn r03_foco_en_la_pagina_visible() {
    let _l = lock();
    let nav = paginas();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    nav.push("editar");
    a.frames(2);
    a.tree.set_focus(Some(id("nombre")));
    a.frames(1);
    escribir(&mut a, "nombre", "Pérez");
    let bytes = a.registry.save_bytes().unwrap();
    drop(a);
    let nav = paginas();
    let b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("editar"));
    assert_eq!(
        b.tree.focused(),
        Some(id("nombre")),
        "R03: la página vuelve sin foco"
    );
}

#[test]
fn r04_campo_seguro_nunca_vuelve_enfocado() {
    let _l = lock();
    let (a, b) = ciclo("clave");
    drop(a);
    assert_eq!(
        b.tree.focused(),
        None,
        "R04: un campo seguro no recupera el foco"
    );
}

#[test]
fn r05_sin_foco_no_se_enfoca_nada() {
    let _l = lock();
    let mut a = arrancar(None, None, formulario);
    a.tree.set_focus(Some(id("nombre")));
    escribir(&mut a, "nombre", "Ruiz");
    a.tree.set_focus(None);
    a.frames(1);
    let bytes = a.registry.save_bytes().unwrap();
    drop(a);
    let b = arrancar(Some(&bytes), None, formulario);
    assert_eq!(b.tree.focused(), None, "R05: nada tenía el foco");
}

#[test]
fn r06_foco_tras_el_borrador() {
    let _l = lock();
    let (a, mut b) = ciclo("nombre");
    drop(a);
    // El borrador vuelve y el foco también; escribir sigue en el mismo campo.
    assert_eq!(
        b.tree.focused(),
        Some(id("nombre")),
        "R06: sin foco no se puede seguir"
    );
    escribir(&mut b, "nombre", "z");
}

#[test]
fn r07_sin_captura_no_hay_foco() {
    let _l = lock();
    let b = arrancar(None, None, formulario);
    assert_eq!(
        b.tree.focused(),
        None,
        "R07: una app nueva arranca sin foco"
    );
}
