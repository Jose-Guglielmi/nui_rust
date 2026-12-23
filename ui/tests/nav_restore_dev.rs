//! P070: en `nui dev`, recrear la app varias veces dentro del mismo proceso no
//! pierde la pila, y la pila de desarrollo no compite con la del registro.
//!
//! Usa el archivo real de `nui dev` y la app real sin ventana. Valores
//! sintéticos.
#![cfg(debug_assertions)]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{StateRuntime, drain_ui};
use engine::tree::WidgetTree;
use std::cell::Cell;
use std::rc::Rc;

use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{Config, RestorationRegistry};

static LOCK: Mutex<()> = Mutex::new(());

struct Dev {
    dir: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Dev {
    fn new(name: &str) -> Self {
        let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("p070-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::set_var("NUI_HOT_STATE_FILE", dir.join("hot-state"));
            std::env::set_var("NUI_DEV_SESSION", "p070");
        }
        Self { dir, _guard: guard }
    }

    /// Guarda, termina el proceso y empieza otro.
    fn rebuild(&self, gen_: Gen) {
        let _ = ui::hot::save_kept_state();
        drop(gen_);
        ui::hot::reset_kept_state_for_test();
    }
}

impl Drop for Dev {
    fn drop(&mut self) {
        ui::hot::reset_kept_state_for_test();
        unsafe {
            std::env::remove_var("NUI_HOT_STATE_FILE");
            std::env::remove_var("NUI_DEV_SESSION");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    nav: Navigator,
    montajes: Rc<Cell<usize>>,
}

impl Gen {
    fn new() -> Self {
        Self::with(None)
    }

    fn with(registry: Option<RestorationRegistry>) -> Self {
        let (nav, montajes) = (Navigator::new(), Rc::new(Cell::new(0)));
        for name in ["inicio", "pedidos", "detalle", "editar"] {
            let montajes = Rc::clone(&montajes);
            nav.route(name, move |ui, _| {
                montajes.set(montajes.get() + 1);
                let _ = ui.text("página").mount();
            });
        }
        nav.restore_with("detalle", |id| Some(id.to_owned()));
        nav.start("inicio");
        let app = App::new("dev").navigator(nav.clone());
        let app = match registry {
            Some(registry) => app.restoration(registry),
            None => app,
        };
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut started = Self {
            config,
            tree,
            nav,
            montajes,
        };
        started.frame();
        started
    }

    fn frame(&mut self) {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn stack(&self) -> Vec<String> {
        self.nav.stack().get()
    }
}

/// Recrear la Activity dentro del proceso conserva la pila todas las veces,
/// venga del archivo o no.
#[test]
fn p070_recrear_varias_veces_conserva_la_pila() {
    for from_file in [false, true] {
        let dev = Dev::new("recrear");
        let mut app = Gen::new();
        app.nav.push("pedidos");
        app.nav.push_with("detalle", "154");
        app.frame();
        let expected = app.stack();
        let instances = app.nav.page_instances();
        assert_eq!(expected, ["inicio", "pedidos", "detalle"]);
        if from_file {
            dev.rebuild(app);
            app = Gen::new();
            assert_eq!(app.stack(), expected, "desde el archivo");
        }
        for round in 1..=3 {
            drop(app);
            app = Gen::new();
            assert_eq!(app.stack(), expected, "archivo={from_file} vuelta={round}");
            assert_eq!(app.nav.page_instances(), instances);
        }
    }
}

fn registry() -> RestorationRegistry {
    RestorationRegistry::new(Config::new("dev"))
}

/// Con las dos pilas, manda la del registro y solo ella se monta. Sin bytes del
/// registro, sigue la de `nui dev`, completa, como antes.
#[test]
fn la_pila_del_registro_manda_sobre_la_de_nui_dev() {
    let dev = Dev::new("precedencia");
    let mut a = Gen::with(Some(registry()));
    a.nav.push("pedidos");
    a.nav.push_with("detalle", "154");
    a.frame();
    let bytes = {
        let registry = registry();
        let mut b = Gen::with(Some(registry.clone()));
        b.nav.push("editar");
        b.frame();
        let bytes = registry.save_bytes().unwrap();
        drop(b);
        bytes
    };
    dev.rebuild(a);
    let registry = registry();
    registry.load_bytes(&bytes).unwrap();
    let b = Gen::with(Some(registry));
    assert_eq!(b.stack(), ["inicio", "editar"]);
    assert_eq!(b.montajes.get(), 1, "una sola restauración");
    drop(b);
    let c = Gen::with(Some(RestorationRegistry::new(Config::new("dev"))));
    assert_eq!(
        c.stack(),
        ["inicio", "editar"],
        "nui dev guarda la pila vigente"
    );
    assert_eq!(c.montajes.get(), 2, "la de nui dev monta todas");
}
