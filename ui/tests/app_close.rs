//! Contrato del cierre de una app: orden, idempotencia, reentrada desde las
//! limpiezas, clones externos, persistencia y tareas tardías.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use engine::config::FrameInfo;
use engine::error::PersistError;
use engine::input::test_support::{Pointer, send};
use engine::state::persistence::{
    FallibleCodec, FlushStatus, discard_failed_orphans, flush_status, flush_with_timeout,
    persist_fallible_with_options,
};
use engine::state::resource::Resource;
use engine::state::{
    Admission, PersistOptions, Signal, StateRuntime, Store, TaskOptions, default_executor, drain_ui,
};
use engine::taffy::{Size, Style, prelude::length};
use engine::tree::{Paint, WidgetTree};
use engine::{EngineConfig, InputState};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Registration, RestorationRegistry};
use ui::scope::PersistOnDismount;
use ui::{Scope, UiContext};

/// La cola de notificaciones y el worker de guardado son del proceso.
static LOCK: Mutex<()> = Mutex::new(());

const NEVER: PersistOptions = PersistOptions {
    debounce: Duration::from_secs(3600),
};
const LONG: Duration = Duration::from_secs(30);
const VIEWPORT: [f32; 2] = [360.0, 640.0];

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

type Log = Rc<RefCell<Vec<String>>>;

fn anotar(log: &Log, entrada: &str) {
    log.borrow_mut().push(entrada.to_string());
}

/// Anota cuando se destruye.
struct Testigo(Log, &'static str);

impl Drop for Testigo {
    fn drop(&mut self) {
        anotar(&self.0, self.1);
    }
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
}

impl Gen {
    fn new(app: App) -> Self {
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut gen_ = Self { config, tree };
        gen_.frame();
        gen_
    }

    fn nav(nav: &Navigator) -> Self {
        Self::new(App::new("cierre").navigator(nav.clone()))
    }

    fn frame(&mut self) {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        drenar(&mut self.tree);
    }
}

fn drenar(tree: &mut WidgetTree) {
    let _ = drain_ui(&StateRuntime::new(), tree);
}

/// Navegador con las rutas `a` y `b`; cada una corre `vista` con su nombre.
fn rutas(vista: impl for<'a> Fn(&mut UiContext<'a>, &'static str) + 'static) -> Navigator {
    let nav = Navigator::new();
    let vista = Rc::new(vista);
    for nombre in ["a", "b"] {
        let vista = Rc::clone(&vista);
        nav.route(nombre, move |ui, _| vista(ui, nombre));
    }
    nav.start("a");
    nav
}

// ------------------------------------------------------------ idempotencia

#[test]
fn cerrar_dos_veces_corre_todo_una_sola_vez() {
    let _lock = lock();
    let log = Log::default();
    let l = log.clone();
    let nav = rutas(move |ui, nombre| {
        let l = l.clone();
        ui.scope().on_cleanup(move || anotar(&l, nombre));
    });
    let mut app = Gen::nav(&nav);
    nav.push("b");
    app.frame();
    app.tree.teardown();
    assert_eq!(*log.borrow(), ["a", "b"]);
    assert_eq!(app.tree.stats().total, 0, "también retira los nodos");
    app.tree.teardown();
    // Un frame tardío tampoco vuelve a montar nada.
    nav.push("b");
    app.frame();
    let Gen { config, tree } = app;
    drop((tree, config));
    assert_eq!(*log.borrow(), ["a", "b"]);
}

#[test]
fn desmontar_a_mano_y_despues_destruir() {
    let _lock = lock();
    let log = Log::default();
    let raiz = Rc::new(RefCell::new(None));
    let (l, r) = (log.clone(), raiz.clone());
    let mut app = Gen::new(App::new("manual").root(move |ui| {
        *r.borrow_mut() = Some(ui.scope().clone());
        ui.scope().on_cleanup(move || anotar(&l, "raíz"));
    }));
    let mut scope: Scope = raiz.take().unwrap();
    scope.dismount(&mut app.tree);
    drop(app);
    assert_eq!(*log.borrow(), ["raíz"]);
}

#[test]
fn el_arbol_admite_otra_app_y_cerrar_la_vieja_no_la_toca() {
    let _lock = lock();
    let log = Log::default();
    let montar = |tree: &mut WidgetTree, nombre: &'static str| {
        let l = log.clone();
        let nav = Navigator::new();
        nav.route("a", move |ui, _| {
            let l = l.clone();
            ui.scope().on_cleanup(move || anotar(&l, nombre));
        });
        nav.start("a");
        let mut config = ui::app::config(App::new(nombre).navigator(nav.clone()));
        config.build_ui.take().unwrap()(tree);
        config.on_frame.as_mut().unwrap()(tree, FrameInfo::default());
        (config, nav)
    };
    let mut tree = WidgetTree::new();
    let (primera, _) = montar(&mut tree, "primera");
    tree.teardown();
    let (segunda, nav) = montar(&mut tree, "segunda");
    drop(primera);
    assert_eq!(nav.current().as_deref(), Some("a"));
    assert_eq!(*log.borrow(), ["primera"]);
    drop(segunda);
    drop(tree);
    assert_eq!(*log.borrow(), ["primera", "segunda"]);
}

// ----------------------------------------------------------- clones externos

#[test]
fn un_navigator_externo_queda_cerrado_y_no_retiene_nada() {
    let _lock = lock();
    let log = Log::default();
    let captura = Testigo(log.clone(), "captura de ruta");
    let nav = Navigator::new();
    nav.route("a", move |_, _| {
        let _ = &captura;
    });
    nav.start("a");
    let app = Gen::nav(&nav);
    let pila = nav.stack();
    drop(app);
    assert_eq!(*log.borrow(), ["captura de ruta"], "las rutas se sueltan");
    assert_eq!(nav.current(), None);
    assert!(!nav.pop());
    assert_eq!(pila.get(), ["a"], "la última pila publicada no se borra");

    let tardia = Testigo(log.clone(), "ruta tardía");
    nav.route("b", move |_, _| {
        let _ = &tardia;
    });
    assert_eq!(log.borrow().last().unwrap(), "ruta tardía", "no se retiene");
    nav.push("a");
    nav.push_with("a", "x");
    nav.replace("a");
    nav.transition(5.0).without_transition();
    assert_eq!(nav.current(), None);
    assert!(nav.page_instances().is_empty());
}

#[test]
fn un_navigator_usado_no_sirve_para_otra_app_ni_la_perjudica() {
    let _lock = lock();
    let montajes = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&montajes);
    let nav = rutas(move |_, _| cuenta.set(cuenta.get() + 1));
    let mut primera = Gen::nav(&nav);
    assert_eq!(montajes.get(), 1);
    // La segunda arranca sin navegación y al cerrarse no cierra la primera.
    drop(Gen::nav(&nav));
    drop(ui::app::config(
        App::new("sin montar").navigator(nav.clone()),
    ));
    nav.push("b");
    primera.frame();
    assert_eq!(nav.current().as_deref(), Some("b"));
    assert_eq!(montajes.get(), 2);
    drop(primera);
    drop(Gen::nav(&nav));
    assert_eq!(montajes.get(), 2);
}

#[test]
fn un_scope_y_una_senal_externos_siguen_siendo_validos() {
    let _lock = lock();
    let (scope, senal) = (Rc::new(RefCell::new(None)), Rc::new(RefCell::new(None)));
    let (s, v) = (scope.clone(), senal.clone());
    let nav = rutas(move |ui, _| {
        let valor = Signal::new(3);
        ui.scope().own_subscription(valor.subscribe(|_| {}));
        *s.borrow_mut() = Some(ui.scope().clone());
        *v.borrow_mut() = Some(valor);
    });
    drop(Gen::nav(&nav));
    let (scope, senal): (Scope, Signal<i32>) = (scope.take().unwrap(), senal.take().unwrap());
    assert!(scope.disposed());
    assert_eq!(scope.stats().children, 0);
    assert_eq!(scope.stats().subscriptions, 0);
    assert_eq!((senal.get(), senal.subscriber_count()), (3, 0));
    let corrio = Rc::new(Cell::new(false));
    let c = Rc::clone(&corrio);
    scope.on_cleanup(move || c.set(true));
    assert!(corrio.get(), "un scope cerrado limpia en el acto");
}

// ---------------------------------------------------------------- reentrada

#[test]
fn las_limpiezas_del_cierre_no_reactivan_la_navegacion() {
    let _lock = lock();
    let (log, interno) = (Log::default(), Rc::new(RefCell::new(None::<Navigator>)));
    let (l, n) = (log.clone(), interno.clone());
    let nav = rutas(move |ui, nombre| {
        anotar(&l, &format!("monta {nombre}"));
        let (l, nav) = (l.clone(), n.borrow().clone().unwrap());
        ui.scope().on_cleanup(move || {
            anotar(&l, &format!("limpia {nombre}"));
            nav.push("a");
            nav.replace("b");
            nav.route("c", |_, _| panic!("no se monta"));
            nav.push("c");
            assert!(!nav.pop());
        });
    });
    *interno.borrow_mut() = Some(nav.clone());
    let mut app = Gen::nav(&nav);
    nav.push("b");
    app.frame();
    interno.take();
    app.tree.teardown();
    app.frame();
    drop(app);
    assert_eq!(
        *log.borrow(),
        ["monta a", "monta b", "limpia a", "limpia b"]
    );
}

/// Contraste: en un `pop` normal la misma limpieza sí navega.
#[test]
fn navegar_desde_una_limpieza_sigue_valiendo_en_un_pop() {
    let _lock = lock();
    let nav = Navigator::new();
    let interno = nav.clone();
    nav.route("a", |_, _| {});
    nav.route("c", |_, _| {});
    nav.route("b", move |ui, _| {
        let nav = interno.clone();
        ui.scope().on_cleanup(move || nav.push("c"));
    });
    nav.start("a");
    let mut app = Gen::nav(&nav);
    nav.push("b");
    app.frame();
    assert!(nav.pop());
    app.frame();
    assert_eq!(nav.stack().get(), ["a", "c"]);
    nav.replace("b");
    app.frame();
    drop(app);
    assert_eq!(nav.current(), None);
}

#[test]
fn una_limpieza_puede_usar_scopes_senales_contexto_y_registro() {
    let _lock = lock();
    let log = Log::default();
    let global = Signal::new(0);
    let registro = RestorationRegistry::new(Config::new("cierre"));
    let (l, g, r) = (log.clone(), global.clone(), registro.clone());
    let app = App::new("cierre")
        .restoration(registro.clone())
        .root(move |ui| {
            let store = ui.context_store().cloned().unwrap().child();
            store.provide(7_u32);
            let (hijo, propio) = (ui.scope().child(), ui.scope().clone());
            let en_hijo = l.clone();
            hijo.on_cleanup(move || anotar(&en_hijo, "hijo"));
            let valor = Signal::new(1);
            assert_eq!(restore::value(ui, "v", &valor), Registration::Registered);
            ui.scope().on_cleanup(move || {
                assert_eq!(store.resolve::<u32>().ok(), Some(7));
                assert!(
                    store.resolve::<engine::SemanticsHandle>().is_ok(),
                    "el contexto de la app dura hasta terminar el desmontaje"
                );
                g.set(g.get() + 1);
                assert!(!hijo.is_mounted());
                let l = l.clone();
                propio.on_cleanup(move || anotar(&l, "registrada al cerrar"));
                propio.own_subscription(g.subscribe(|_| panic!("suscripción tardía")));
                assert!(r.capture().is_none(), "el registro ya terminó");
                drop(valor);
            });
        });
    let app = Gen::new(app);
    drop(app);
    drenar(&mut WidgetTree::new());
    assert_eq!(*log.borrow(), ["hijo", "registrada al cerrar"]);
    assert_eq!((global.get(), global.subscriber_count()), (1, 0));
}

#[test]
fn una_pagina_puede_cerrar_la_app_mientras_navega() {
    let _lock = lock();
    let log = Log::default();
    let l = log.clone();
    let nav = Navigator::new();
    nav.route("a", move |ui, _| {
        let l = l.clone();
        ui.scope().on_cleanup(move || anotar(&l, "a"));
    });
    nav.route("cierra", |ui, _| ui.tree_mut().teardown());
    nav.start("a");
    let mut app = Gen::nav(&nav);
    nav.push("cierra");
    nav.push("a");
    app.frame();
    assert_eq!(*log.borrow(), ["a"]);
    assert_eq!(nav.current(), None);
    assert_eq!(nav.stack().get(), ["a"], "cerrar no publica una pila vacía");
    drop(app);
    assert_eq!(*log.borrow(), ["a"]);
}

#[test]
fn un_cierre_que_registra_otro_no_se_repite_sin_fin() {
    fn registrar(tree: &mut WidgetTree, veces: &Rc<Cell<u32>>) {
        let veces = Rc::clone(veces);
        tree.on_teardown(move |tree| {
            veces.set(veces.get() + 1);
            registrar(tree.unwrap(), &veces);
        });
    }
    let veces = Rc::new(Cell::new(0));
    let mut tree = WidgetTree::new();
    registrar(&mut tree, &veces);
    tree.teardown();
    assert_eq!(veces.get(), 1);
    drop(tree);
    assert_eq!(veces.get(), 2);
}

#[test]
fn con_un_editor_enfocado_el_blur_no_reabre_nada() {
    let _lock = lock();
    let nav = Navigator::new();
    let interno = nav.clone();
    let log = Log::default();
    let l = log.clone();
    nav.route("a", move |ui, _| {
        let editor = ui.text_field().value("QA").height(40.0).mount().unwrap();
        let (nav, l) = (interno.clone(), l.clone());
        let _ = ui.tree_mut().add_blur_listener(
            editor.id(),
            Box::new(move |_, _| {
                anotar(&l, "blur");
                nav.push("a");
            }),
        );
        ui.tree_mut().set_focus(Some(editor.id()));
    });
    nav.start("a");
    let mut app = Gen::nav(&nav);
    assert!(app.tree.focused().is_some());
    app.tree.teardown();
    app.frame();
    assert!(app.tree.focused().is_none());
    assert!(log.borrow().len() <= 1);
    assert_eq!(nav.current(), None);
}

#[test]
fn durante_un_arrastre() {
    let _lock = lock();
    let log = Log::default();
    let l = log.clone();
    let nav = rutas(move |ui, _| {
        let estilo = Style {
            size: Size {
                width: length(200.0),
                height: length(100.0),
            },
            ..Style::default()
        };
        let padre = ui.parent();
        let caja = ui
            .tree_mut()
            .create_widget(Some(padre), estilo, Paint::None);
        let (arrastre, l) = (l.clone(), l.clone());
        let _ = ui.tree_mut().add_drag_listener(
            caja,
            Box::new(move |_, info| anotar(&arrastre, &format!("{:?}", info.phase))),
        );
        ui.scope().on_cleanup(move || anotar(&l, "limpia"));
    });
    let mut app = Gen::nav(&nav);
    let raiz = app.tree.root().unwrap();
    let [width, height] = VIEWPORT;
    app.tree.compute_layout(raiz, Size { width, height });
    let (mut input, ahora) = (InputState::new(), Instant::now());
    let mut mover = |tree: &mut WidgetTree, ms, puntero| {
        let cuando = ahora + Duration::from_millis(ms);
        send(&mut input, tree, VIEWPORT, puntero, cuando);
    };
    mover(&mut app.tree, 0, Pointer::Move([20.0, 20.0]));
    mover(&mut app.tree, 10, Pointer::Down);
    mover(&mut app.tree, 20, Pointer::Move([80.0, 60.0]));
    assert!(!log.borrow().is_empty(), "hay un arrastre en curso");
    log.borrow_mut().clear();
    app.tree.teardown();
    let tras_cerrar = log.borrow().len();
    assert_eq!(log.borrow().iter().filter(|e| *e == "limpia").count(), 1);
    // El gesto sigue en el dedo, pero ya no tiene destino.
    mover(&mut app.tree, 30, Pointer::Move([90.0, 70.0]));
    mover(&mut app.tree, 40, Pointer::Up);
    assert_eq!(log.borrow().len(), tras_cerrar);
}

// ------------------------------------------------------------- persistencia

/// Persistencia en memoria: registra cada escritura.
fn disco(escrito: &Arc<Mutex<Vec<u32>>>) -> FallibleCodec<u32> {
    let escrito = Arc::clone(escrito);
    FallibleCodec {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |valor| {
            escrito.lock().unwrap().push(*valor);
            Ok(())
        }),
    }
}

/// App con una página por codec, todas abiertas: solo se ve la última.
fn con_guardado(paginas: Vec<(FallibleCodec<u32>, PersistOnDismount)>) -> (Gen, Vec<Store<u32>>) {
    let stores = Rc::new(RefCell::new(Vec::new()));
    let nav = Navigator::new();
    let total = paginas.len();
    for (n, (codec, politica)) in paginas.into_iter().enumerate() {
        let (stores, codec) = (Rc::clone(&stores), Cell::new(Some(codec)));
        nav.route(n.to_string(), move |ui, _| {
            let store = Store::new(0);
            let codec = codec.take().unwrap();
            let handle = persist_fallible_with_options(&store, codec, None, NEVER);
            ui.scope().own_persist_with(handle, politica);
            stores.borrow_mut().push(store);
        });
    }
    nav.start("0");
    for n in 1..total {
        nav.push(n.to_string());
    }
    let app = Gen::nav(&nav);
    let stores = stores.take();
    assert_eq!(stores.len(), total);
    (app, stores)
}

#[test]
fn el_cierre_guarda_lo_confirmado_de_cada_pagina_una_vez() {
    let _lock = lock();
    let discos = [(); 3].map(|()| Arc::new(Mutex::new(Vec::new())));
    let paginas = discos.iter().map(|d| (disco(d), PersistOnDismount::Save));
    let (mut app, stores) = con_guardado(paginas.collect());
    // Cubiertas incluidas; uno drenado y los demás sin drenar.
    stores[0].dispatch(|v| *v = 10);
    drenar(&mut app.tree);
    stores[1].dispatch(|v| *v = 20);
    stores[2].dispatch(|v| *v = 30);
    app.tree.teardown();
    app.tree.teardown();
    drop(app);
    assert_eq!(flush_with_timeout(LONG).status, FlushStatus::Completed);
    let escrito = discos.map(|d| d.lock().unwrap().clone());
    assert_eq!(escrito, [vec![10], vec![20], vec![30]]);
    // La app se fue: los cambios posteriores ya no son suyos.
    stores[0].dispatch(|v| *v = 99);
    drenar(&mut WidgetTree::new());
    assert_eq!(flush_status().pending, 0);
}

#[test]
fn el_cierre_respeta_descartar() {
    let _lock = lock();
    let escrito = Arc::new(Mutex::new(Vec::new()));
    let (app, stores) = con_guardado(vec![(disco(&escrito), PersistOnDismount::Discard)]);
    stores[0].dispatch(|v| *v = 5);
    drop(app);
    assert_eq!(flush_with_timeout(LONG).status, FlushStatus::Completed);
    assert!(escrito.lock().unwrap().is_empty());
}

#[test]
fn el_cierre_no_espera_una_escritura_lenta_y_se_puede_reabrir() {
    let _lock = lock();
    let escrito = Arc::new(Mutex::new(Vec::new()));
    let (entro_tx, entro) = mpsc::channel();
    let (abrir, puerta) = mpsc::channel::<()>();
    let puerta = Mutex::new(puerta);
    let FallibleCodec { load, save } = disco(&escrito);
    let lento = FallibleCodec {
        load,
        save: Box::new(move |valor: &u32| {
            let _ = entro_tx.send(*valor);
            let _ = puerta.lock().unwrap().recv();
            save(valor)
        }),
    };
    let (app, stores) = con_guardado(vec![(lento, PersistOnDismount::Save)]);
    stores[0].dispatch(|v| *v = 1);
    // La puerta sigue cerrada: si `drop` esperara al disco no volvería.
    drop(app);
    assert_eq!(entro.recv_timeout(LONG), Ok(1));
    let (siguiente, _) = con_guardado(vec![(disco(&escrito), PersistOnDismount::Save)]);
    assert!(escrito.lock().unwrap().is_empty());
    drop(abrir);
    assert_eq!(flush_with_timeout(LONG).status, FlushStatus::Completed);
    assert_eq!(*escrito.lock().unwrap(), [1]);
    drop(siguiente);
    assert_eq!(*escrito.lock().unwrap(), [1], "reabrir no reescribe");
}

#[test]
fn un_guardado_fallido_del_cierre_queda_huerfano_y_se_reintenta() {
    let _lock = lock();
    let escrito = Arc::new(Mutex::new(Vec::new()));
    let falla = Arc::new(AtomicBool::new(true));
    let (f, FallibleCodec { load, save }) = (Arc::clone(&falla), disco(&escrito));
    let codec = FallibleCodec {
        load,
        save: Box::new(move |valor: &u32| {
            if f.load(Ordering::SeqCst) {
                return Err(PersistError::corrupt("fallo sintético"));
            }
            save(valor)
        }),
    }
    .for_destination("qa-013d1-huerfano");
    let (app, stores) = con_guardado(vec![(codec, PersistOnDismount::Save)]);
    stores[0].dispatch(|v| *v = 8);
    drop((app, stores));
    let informe = flush_with_timeout(LONG);
    assert_eq!((informe.failed, informe.orphaned), (1, 1), "{informe:?}");
    falla.store(false, Ordering::SeqCst);
    assert_eq!(flush_with_timeout(LONG).status, FlushStatus::Completed);
    assert_eq!(*escrito.lock().unwrap(), [8]);
    assert_eq!(discard_failed_orphans(), 0);
}

// ------------------------------------------------------------------- tareas

/// Una tarea que ignora la cancelación termina después del cierre: su resultado
/// no se publica ni llega a la generación siguiente.
#[test]
fn una_respuesta_tardia_no_modifica_otra_generacion() {
    let _lock = lock();
    let session = default_executor().unwrap().open_session();
    let (soltar, espera) = mpsc::channel::<()>();
    let (fin_tx, fin) = mpsc::channel::<()>();
    let recurso = Resource::<u32, String>::new();
    let (empezo_tx, empezo) = mpsc::channel::<()>();
    let tarea = match recurso.load_cancellable_in(&session, TaskOptions::default(), move |_| {
        empezo_tx.send(()).unwrap();
        let _ = espera.recv();
        fin_tx.send(()).unwrap();
        Ok(1)
    }) {
        Admission::Accepted(tarea) | Admission::Replaced(tarea) => tarea,
        Admission::Rejected(motivo) => panic!("{motivo:?}"),
    };
    let tarea = Cell::new(Some(tarea));
    let app = Gen::new(App::new("tarea").root(move |ui| {
        assert!(ui.scope().own_task(tarea.take().unwrap()));
    }));
    empezo.recv_timeout(LONG).unwrap();
    drop(app);

    let siguiente = Signal::new(0);
    let vista = siguiente.clone();
    let mut app = Gen::new(App::new("siguiente").root(move |ui| {
        ui.scope().own_subscription(vista.subscribe(|_| {}));
    }));
    drop(soltar);
    fin.recv_timeout(LONG).unwrap();
    session.close(LONG);
    app.frame();
    assert!(recurso.value().is_none(), "el resultado tardío se descarta");
    assert_eq!(siguiente.get(), 0);
}

// ------------------------------------------------------------------ pánicos

#[test]
fn si_una_limpieza_falla_no_hay_doble_panico_y_el_resto_se_libera() {
    let _lock = lock();
    let log = Log::default();
    let l = log.clone();
    let nav = rutas(move |ui, nombre| {
        let testigo = Testigo(l.clone(), nombre);
        ui.scope().on_cleanup(move || {
            let _testigo = testigo;
            assert!(nombre != "a", "fallo sintético");
        });
    });
    let mut app = Gen::nav(&nav);
    nav.push("b");
    app.frame();
    let Gen { config, tree } = app;
    let fallo = catch_unwind(AssertUnwindSafe(|| drop(tree)));
    assert!(fallo.is_err(), "el fallo de la app no se oculta");
    drop(config);
    assert_eq!(*log.borrow(), ["a", "b"]);
    assert_eq!(nav.current(), None);
}

#[test]
fn destruir_la_app_durante_un_panico_no_corre_limpiezas() {
    let _lock = lock();
    let log = Log::default();
    let l = log.clone();
    let nav = rutas(move |ui, _| {
        let (l, testigo) = (l.clone(), Testigo(l.clone(), "soltado"));
        ui.scope().on_cleanup(move || {
            let _testigo = testigo;
            anotar(&l, "limpieza");
        });
    });
    let app = Gen::nav(&nav);
    let fallo = catch_unwind(AssertUnwindSafe(move || {
        let _app = app;
        panic!("fallo sintético");
    }));
    assert!(fallo.is_err());
    assert_eq!(*log.borrow(), ["soltado"]);
    assert_eq!(nav.current(), None);
}

#[derive(Clone, PartialEq)]
struct Fila {
    id: i64,
}

/// Cuarentena: no se toca el árbol ni corren limpiezas de la app, pero tampoco
/// queda nada en los registros globales para la generación siguiente.
#[test]
fn una_app_abandonada_se_suelta_sin_correr_su_codigo() {
    let _lock = lock();
    let log = Log::default();
    let escrito = Arc::new(Mutex::new(Vec::new()));
    let (l, codec) = (log.clone(), Cell::new(Some(disco(&escrito))));
    let (debil, guardado) = (Rc::new(RefCell::new(None)), Rc::new(RefCell::new(None)));
    let (d, g) = (debil.clone(), guardado.clone());
    let nav = Navigator::new();
    nav.route("a", move |ui, _| {
        let visible = Signal::new(true);
        let filas = Signal::new(vec![Fila { id: 1 }, Fila { id: 2 }]);
        *d.borrow_mut() = Some((visible.downgrade(), filas.downgrade()));
        // Los flujos viven en registros globales con lo que capturan sus ramas.
        let en_rama = Rc::new(Testigo(l.clone(), "flujo"));
        let en_fila = Rc::new(Testigo(l.clone(), "flujo"));
        let _ = ui::view!(ui => Column {
            key: "raiz",
            if visible { Text { key: "t", text: { en_rama.1.to_string() } } }
            for fila in filas, key = fila.id {
                Text { key: "f", text: { format!("{}{}", en_fila.1, fila.id) } }
            }
        });
        let store = Store::new(0);
        let codec = codec.take().unwrap();
        let handle = persist_fallible_with_options(&store, codec, None, NEVER);
        ui.scope().own_persist(handle);
        *g.borrow_mut() = Some(store);
        let (l, testigo) = (l.clone(), Testigo(l.clone(), "soltado"));
        ui.scope().on_cleanup(move || {
            let _testigo = testigo;
            anotar(&l, "limpieza");
        });
    });
    nav.start("a");
    let mut app = Gen::nav(&nav);
    app.tree.abandon();
    drop(app);
    log.borrow_mut().sort();
    assert_eq!(*log.borrow(), ["flujo", "flujo", "soltado"]);
    let (visible, filas) = debil.take().unwrap();
    assert!(visible.upgrade().is_none() && filas.upgrade().is_none());
    assert_eq!(nav.current(), None);
    // La persistencia quedó desconectada: un cambio posterior no se guarda.
    let store: Store<u32> = guardado.take().unwrap();
    store.dispatch(|v| *v = 9);
    drenar(&mut WidgetTree::new());
    assert_eq!(flush_with_timeout(LONG).status, FlushStatus::Completed);
    assert!(escrito.lock().unwrap().is_empty());
}
