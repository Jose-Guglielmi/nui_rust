//! Reglas del desmontaje que no se ven con la API pública (014-B3.2): lo que se guarda en
//! Android después de un pánico, y soltar un scope de una app en cuarentena.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use engine::state::{PersistCodec, Signal, Store, persist, persistence};

use super::*;

/// El worker de guardado es del proceso.
fn en_serie() -> MutexGuard<'static, ()> {
    static SERIE: Mutex<()> = Mutex::new(());
    SERIE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Aplica las reglas de Android mientras vive.
struct Android;

impl Android {
    fn activar() -> Self {
        ANDROID_RULES.with(|rules| rules.set(true));
        Self
    }
}

impl Drop for Android {
    fn drop(&mut self) {
        ANDROID_RULES.with(|rules| rules.set(false));
    }
}

#[derive(Clone, Default)]
struct Disco(Arc<Mutex<Vec<u32>>>);

impl Disco {
    fn abrir(&self) -> (Store<u32>, PersistHandle) {
        let store = Store::new(0);
        let destino = Arc::clone(&self.0);
        let codec = PersistCodec {
            load: Box::new(|| None),
            save: Box::new(move |valor| destino.lock().unwrap().push(*valor)),
        };
        let handle = persist(&store, codec);
        (store, handle)
    }

    fn ultimo(&self) -> Option<u32> {
        let _ = persistence::flush_with_timeout(Duration::from_secs(10));
        self.0.lock().unwrap().last().copied()
    }
}

fn scope_en(tree: &WidgetTree) -> Scope {
    let scope = Scope::new();
    scope.bind(tree).unwrap();
    scope
}

fn falla(correr: impl FnOnce()) -> bool {
    catch_unwind(AssertUnwindSafe(correr)).is_err()
}

/// Una página cuya limpieza deja el estado de la app a medias, y falla si se pide.
fn app_con_pagina(tree: &WidgetTree, rompe: bool) -> (Scope, Disco) {
    let app = scope_en(tree);
    let disco = Disco::default();
    let (store, handle) = disco.abrir();
    app.own_persist(handle);
    store.dispatch(|v| *v = 1);
    app.child().on_cleanup(move || {
        store.dispatch(|v| *v = 2);
        assert!(!rompe, "falla pedida");
    });
    (app, disco)
}

#[test]
fn en_android_despues_de_un_panico_se_guarda_lo_confirmado_antes() {
    let _serie = en_serie();
    let _android = Android::activar();
    let mut tree = WidgetTree::new();
    let (mut app, disco) = app_con_pagina(&tree, true);
    assert!(falla(|| app.dismount(&mut tree)));
    assert_eq!(disco.ultimo(), Some(1));
}

#[test]
fn en_android_sin_panico_se_guarda_lo_ultimo() {
    let _serie = en_serie();
    let _android = Android::activar();
    let mut tree = WidgetTree::new();
    let (mut app, disco) = app_con_pagina(&tree, false);
    app.dismount(&mut tree);
    assert_eq!(disco.ultimo(), Some(2));
}

#[test]
fn en_escritorio_se_guarda_lo_ultimo_tambien_despues_de_un_panico() {
    let _serie = en_serie();
    let mut tree = WidgetTree::new();
    let (mut app, disco) = app_con_pagina(&tree, true);
    assert!(falla(|| app.dismount(&mut tree)));
    assert_eq!(disco.ultimo(), Some(2));
}

/// Lo que ya estaba confirmado en cada scope del subárbol se guarda, y descartar descarta.
#[test]
fn en_android_se_captura_todo_el_subarbol_segun_su_politica() {
    let _serie = en_serie();
    let _android = Android::activar();
    let mut tree = WidgetTree::new();
    let mut app = scope_en(&tree);
    app.child().on_cleanup(|| panic!("falla pedida"));
    let discos: Vec<_> = (0..3)
        .map(|n| {
            let scope = [app.clone(), app.child(), app.child().child()][n].clone();
            let (guarda, descarta) = (Disco::default(), Disco::default());
            for (disco, politica) in [
                (&guarda, PersistOnDismount::Save),
                (&descarta, PersistOnDismount::Discard),
            ] {
                let (store, handle) = disco.abrir();
                scope.own_persist_with(handle, politica);
                store.dispatch(|v| *v = 5);
            }
            (guarda, descarta)
        })
        .collect();
    assert!(falla(|| app.dismount(&mut tree)));
    for (guarda, descarta) in &discos {
        assert_eq!((guarda.ultimo(), descarta.ultimo()), (Some(5), None));
    }
}

/// En cuarentena no corre ninguna limpieza de la app; las del motor, todas.
#[test]
fn abandonar_suelta_todo_aunque_falle_un_destructor() {
    struct Captura(Rc<Cell<usize>>, bool);
    impl Drop for Captura {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
            assert!(!self.1, "falla pedida");
        }
    }
    let _serie = en_serie();
    let app = Scope::new();
    let (vivas, liberadas) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let limpiezas = Rc::new(Cell::new(0));
    let precio = Signal::new(0);
    let disco = Disco::default();
    for n in 0..9 {
        let scope = if n % 3 == 0 { app.clone() } else { app.child() };
        vivas.set(vivas.get() + 1);
        let captura = Captura(Rc::clone(&vivas), n % 2 == 0);
        let corrio = Rc::clone(&limpiezas);
        scope.on_cleanup(move || {
            let _ = &captura;
            corrio.set(corrio.get() + 1);
        });
        let libera = Rc::clone(&liberadas);
        scope.on_release(move || {
            libera.set(libera.get() + 1);
            assert!(n != 4, "falla pedida");
        });
        scope.own_subscription(precio.subscribe(|_| {}));
        let (store, handle) = disco.abrir();
        scope.own_persist(handle);
        drop(store);
    }
    assert!(falla(|| app.abandon()));
    assert!(app.disposed());
    assert_eq!((limpiezas.get(), vivas.get(), liberadas.get()), (0, 0, 9));
    assert_eq!(precio.subscriber_count(), 0);
    app.abandon();
    assert_eq!(liberadas.get(), 9);
}
