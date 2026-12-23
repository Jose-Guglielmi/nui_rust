//! Destruir una app libera todo lo que el motor creó para ella: páginas,
//! scopes, señales, suscripciones, limpiezas y el propio `Navigator`.
//!
//! Se comprueba con referencias débiles y contadores de `Drop`, no con memoria
//! del proceso. Corre igual en debug y en release.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, WeakSignal, drain_ui};
use engine::tree::{WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, RestorationRegistry};
use ui::{Scope, UiContext};

/// La cola de notificaciones es global: las pruebas no la comparten.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cuenta su propia destrucción.
struct Testigo(Rc<Cell<isize>>);

impl Testigo {
    fn new(vivos: &Rc<Cell<isize>>) -> Self {
        vivos.set(vivos.get() + 1);
        Self(Rc::clone(vivos))
    }
}

impl Drop for Testigo {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Lo que la prueba observa de una generación, sin retener nada de ella.
#[derive(Clone, Default)]
struct Sonda {
    vivos: Rc<Cell<isize>>,
    montajes: Rc<Cell<usize>>,
    limpiezas: Rc<Cell<usize>>,
    senales: Rc<RefCell<Vec<WeakSignal<i32>>>>,
}

impl Sonda {
    /// Señal, suscripción, recurso y limpieza propios de `scope`.
    fn usar(&self, scope: &Scope) -> Signal<i32> {
        self.montajes.set(self.montajes.get() + 1);
        let senal = Signal::new(0);
        self.senales.borrow_mut().push(senal.downgrade());
        scope.own_subscription(senal.subscribe(|_| {}));
        let recurso = Testigo::new(&self.vivos);
        let (limpiezas, propia) = (Rc::clone(&self.limpiezas), senal.clone());
        scope.on_cleanup(move || {
            limpiezas.set(limpiezas.get() + 1);
            drop((recurso, propia));
        });
        senal
    }

    /// Ruta o raíz que usa el scope de su página.
    fn vista(&self) -> impl for<'a> Fn(&mut UiContext<'a>, String) + 'static {
        let sonda = self.clone();
        move |ui, _| {
            sonda.usar(ui.scope());
        }
    }

    fn senales_vivas(&self) -> usize {
        let senales = self.senales.borrow();
        senales.iter().filter(|s| s.upgrade().is_some()).count()
    }

    #[track_caller]
    fn comprobar_libre(&self, caso: &str) {
        assert!(self.montajes.get() > 0, "{caso}: no montó nada");
        assert_eq!(self.senales_vivas(), 0, "{caso}: señales retenidas");
        assert_eq!(self.vivos.get(), 0, "{caso}: recursos retenidos");
        assert_eq!(
            self.limpiezas.get(),
            self.montajes.get(),
            "{caso}: cada limpieza corre exactamente una vez"
        );
    }
}

thread_local! {
    static SONDA: RefCell<Sonda> = RefCell::default();
}

fn sonda_actual() -> Sonda {
    SONDA.with(|actual| actual.borrow().clone())
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Orden {
    ConfigAntes,
    ArbolAntes,
}

const ORDENES: [Orden; 2] = [Orden::ConfigAntes, Orden::ArbolAntes];

impl Gen {
    fn new(app: App) -> Self {
        Self::con(ui::app::config(app))
    }

    fn con(mut config: EngineConfig) -> Self {
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        Self { config, tree }
    }

    fn frame(&mut self) -> bool {
        let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        otro
    }

    fn destruir(self, orden: Orden) {
        let Self { config, tree } = self;
        match orden {
            Orden::ConfigAntes => {
                drop(config);
                drop(tree);
            }
            Orden::ArbolAntes => {
                drop(tree);
                drop(config);
            }
        }
        // Como el motor al salir: nada queda encolado para otra generación.
        let _ = drain_ui(&StateRuntime::new(), &mut WidgetTree::new());
    }
}

/// App con `rutas` páginas `p0..pN` y la ruta inicial `p0`.
fn navegador(sonda: &Sonda, rutas: usize) -> Navigator {
    let nav = Navigator::new();
    for n in 0..rutas {
        nav.route(format!("p{n}"), sonda.vista());
    }
    nav.start("p0");
    nav
}

fn app(nav: &Navigator) -> App {
    App::new("ciclo").navigator(nav.clone())
}

/// Corre `caso` con una sonda nueva por cada orden de destrucción.
fn en_cada_orden(nombre: &str, caso: impl Fn(&Sonda) -> Gen) {
    let _lock = lock();
    for orden in ORDENES {
        let sonda = Sonda::default();
        SONDA.with(|actual| *actual.borrow_mut() = sonda.clone());
        caso(&sonda).destruir(orden);
        sonda.comprobar_libre(&format!("{nombre} {orden:?}"));
    }
    SONDA.with(|actual| *actual.borrow_mut() = Sonda::default());
}

// ------------------------------------------------------------- reproducción

/// La reproducción original de P065, sin cambios.
fn reproduccion(con_nav: bool, desmontar: bool) -> bool {
    let debil = Rc::new(RefCell::new(None));
    let scope = Rc::new(RefCell::new(None));
    let (d, s) = (debil.clone(), scope.clone());
    let vista = move |ui: &mut ui::UiContext<'_>| {
        let senal = Signal::new(0);
        *d.borrow_mut() = Some(senal.downgrade());
        *s.borrow_mut() = Some(ui.scope().clone());
        ui.scope().on_cleanup(move || drop(senal));
    };
    let nav = Navigator::new();
    let app = App::new("fuga");
    let app = if con_nav {
        nav.route("a", move |ui, _| vista(ui));
        nav.start("a");
        app.navigator(nav.clone())
    } else {
        app.root(vista)
    };
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    let mut pagina: Scope = scope.borrow_mut().take().unwrap();
    if desmontar {
        pagina.dismount(&mut tree);
    }
    drop((pagina, config, tree, nav));
    let viva = debil.borrow().as_ref().unwrap().upgrade().is_some();
    viva
}

#[test]
fn p065_ninguna_combinacion_retiene_la_senal_de_la_pagina() {
    let _lock = lock();
    for nav in [false, true] {
        for desmontar in [false, true] {
            assert!(
                !reproduccion(nav, desmontar),
                "nav={nav} desmontar={desmontar}"
            );
        }
    }
}

// ------------------------------------------------------- formas de la app

#[test]
fn c01_app_sin_navigator() {
    en_cada_orden("c01", |sonda| {
        let vista = sonda.vista();
        let mut app = Gen::new(App::new("raiz").root(move |ui| vista(ui, String::new())));
        app.frame();
        app
    });
}

#[test]
fn c02_navigator_solo_con_la_pagina_raiz() {
    en_cada_orden("c02", |sonda| {
        let mut app = Gen::new(app(&navegador(sonda, 1)));
        app.frame();
        app
    });
}

#[test]
fn c03_dos_diez_y_cien_paginas_con_las_cubiertas() {
    for paginas in [2, 10, 100] {
        en_cada_orden(&format!("c03/{paginas}"), |sonda| {
            let nav = navegador(sonda, paginas);
            let mut app = Gen::new(app(&nav));
            for n in 1..paginas {
                nav.push(format!("p{n}"));
            }
            app.frame();
            app.frame();
            app.frame();
            app.frame();
            assert_eq!(nav.stack().get().len(), paginas);
            app
        });
    }
}

#[test]
fn c06_la_misma_ruta_varias_veces() {
    en_cada_orden("c06", |sonda| {
        let nav = navegador(sonda, 1);
        let mut app = Gen::new(app(&nav));
        for _ in 0..4 {
            nav.push("p0");
        }
        app.frame();
        assert_eq!(nav.stack().get().len(), 5);
        app
    });
}

#[derive(Clone, PartialEq)]
struct Pedido {
    id: i64,
}

#[ui::component]
fn Linea(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    sonda_actual().usar(ui.scope());
    ui::view!(ui => Text { key: "linea", text: { nombre.clone() } })
}

#[ui::component]
fn Tarjeta(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    sonda_actual().usar(ui.scope());
    ui::view!(ui => Column {
        key: "tarjeta",
        Linea { key: "a", nombre: { nombre.clone() } }
        Linea { key: "b", nombre: { nombre.clone() } }
    })
}

fn vista_compuesta(ui: &mut UiContext<'_>) {
    let pedidos = |ids: [i64; 3]| Signal::new(ids.map(|id| Pedido { id }).to_vec());
    let (activos, cerrados) = (pedidos([1, 2, 3]), pedidos([1, 2, 3]));
    let visible = Signal::new(true);
    let _ = ui::view!(ui => Column {
        key: "pedidos",
        Tarjeta { key: "cabecera", nombre: "cabecera" }
        for pedido in activos, key = pedido.id {
            Linea { key: "fila", nombre: { pedido.id.to_string() } }
        }
        for pedido in cerrados, key = pedido.id {
            Linea { key: "fila", nombre: { pedido.id.to_string() } }
        }
        if visible { Tarjeta { key: "pie", nombre: "pie" } }
    });
}

#[test]
fn c07_componentes_anidados_listas_y_ramas_en_paginas() {
    en_cada_orden("c07", |_| {
        let nav = Navigator::new();
        nav.route("pedidos", |ui, _| vista_compuesta(ui));
        nav.start("pedidos");
        nav.push("pedidos");
        let mut app = Gen::new(app(&nav));
        app.frame();
        app
    });
}

#[test]
fn c08_componentes_anidados_listas_y_ramas_en_la_raiz() {
    en_cada_orden("c08", |_| {
        let mut app = Gen::new(App::new("raiz").root(vista_compuesta));
        app.frame();
        app
    });
}

#[test]
fn c10_una_senal_compartida_sigue_siendo_de_quien_la_tiene() {
    let _lock = lock();
    for orden in ORDENES {
        let sonda = Sonda::default();
        let compartida = Signal::new(7);
        let avisos = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let nav = Navigator::new();
        let (interna, vistos, propia) = (compartida.clone(), avisos.clone(), sonda.clone());
        nav.route("a", move |ui, _| {
            propia.usar(ui.scope());
            let vistos = vistos.clone();
            ui.scope().own_subscription(interna.subscribe(move |_| {
                vistos.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }));
        });
        nav.start("a");
        let mut app = Gen::new(app(&nav));
        app.frame();
        compartida.set(8);
        app.frame();
        assert_eq!(avisos.load(std::sync::atomic::Ordering::Relaxed), 1);
        app.destruir(orden);
        sonda.comprobar_libre("c10");
        assert_eq!(compartida.subscriber_count(), 0, "{orden:?}");
        compartida.set(9);
        let _ = drain_ui(&StateRuntime::new(), &mut WidgetTree::new());
        assert_eq!(compartida.get(), 9);
        assert_eq!(avisos.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}

#[test]
fn c14_con_registro_de_restauracion() {
    en_cada_orden("c14", |sonda| {
        let registro = RestorationRegistry::new(Config::new("ciclo"));
        let nav = Navigator::new();
        let propia = sonda.clone();
        nav.route("a", move |ui, _| {
            let senal = propia.usar(ui.scope());
            let _ = restore::value(ui, "valor", &senal);
        });
        nav.start("a");
        nav.push("a");
        let mut app = Gen::new(app(&nav).restoration(registro));
        app.frame();
        app
    });
}

#[test]
fn c15_una_captura_independiente_sigue_sirviendo() {
    let _lock = lock();
    for orden in ORDENES {
        let sonda = Sonda::default();
        let montar = |registro: &RestorationRegistry, sonda: &Sonda| {
            let ultima = Rc::new(RefCell::new(None));
            let (propia, salida) = (sonda.clone(), Rc::clone(&ultima));
            let app = App::new("ciclo")
                .root(move |ui| {
                    let senal = propia.usar(ui.scope());
                    let _ = restore::value(ui, "valor", &senal);
                    *salida.borrow_mut() = Some(senal);
                })
                .restoration(registro.clone());
            (Gen::new(app), ultima)
        };
        let registro = RestorationRegistry::new(Config::new("ciclo"));
        let (mut app, senal) = montar(&registro, &sonda);
        senal.take().unwrap().set(42);
        app.frame();
        let captura = registro.capture().unwrap();
        let bytes = registro.save_bytes().unwrap();
        app.destruir(orden);
        sonda.comprobar_libre("c15");
        assert!(registro.capture().is_none(), "el registro quedó cerrado");

        let en_memoria = RestorationRegistry::new(Config::new("ciclo"));
        en_memoria.load(captura).unwrap();
        let serializado = RestorationRegistry::new(Config::new("ciclo"));
        serializado.load_bytes(&bytes).unwrap();
        for registro in [en_memoria, serializado] {
            let sonda = Sonda::default();
            let (mut app, senal) = montar(&registro, &sonda);
            app.frame();
            assert_eq!(senal.take().unwrap().get(), 42);
            app.destruir(orden);
            sonda.comprobar_libre("c15 siguiente");
        }
    }
}

#[test]
fn c16_con_navegacion_pendiente() {
    en_cada_orden("c16", |sonda| {
        let nav = navegador(sonda, 2);
        let mut app = Gen::new(app(&nav));
        app.frame();
        nav.push("p1");
        nav.push_with("p1", "x");
        let _ = nav.pop();
        app
    });
}

#[test]
fn c17_durante_una_transicion() {
    en_cada_orden("c17", |sonda| {
        let nav = navegador(sonda, 2);
        nav.transition(10_000.0);
        let mut app = Gen::new(app(&nav));
        app.frame();
        nav.push("p1");
        app.frame();
        app
    });
}

#[test]
fn c18_config_lazy_y_app_lazy() {
    en_cada_orden("c18/config_lazy", |sonda| {
        let sonda = sonda.clone();
        let mut app = Gen::con(ui::app::config_lazy(move || app(&navegador(&sonda, 2))));
        app.frame();
        app
    });
    en_cada_orden("c18/lazy", |sonda| {
        let sonda = sonda.clone();
        let declarada = App::new("l").lazy(move |app| app.navigator(navegador(&sonda, 2)));
        let mut app = Gen::new(declarada);
        app.frame();
        app
    });
}

#[test]
fn c19_una_app_que_falla_al_montar_no_deja_nada() {
    let _lock = lock();
    for en_ruta in [false, true] {
        for orden in ORDENES {
            let sonda = Sonda::default();
            let vista = sonda.vista();
            let falla = move |ui: &mut UiContext<'_>| {
                vista(ui, String::new());
                panic!("fallo sintético");
            };
            let app = if en_ruta {
                let nav = Navigator::new();
                nav.route("a", move |ui, _| falla(ui));
                nav.start("a");
                App::new("falla").navigator(nav)
            } else {
                App::new("falla").root(falla)
            };
            let mut config = ui::app::config(app);
            let mut tree = WidgetTree::new();
            let montar = config.build_ui.take().unwrap();
            let fallo = catch_unwind(AssertUnwindSafe(|| {
                montar(&mut tree);
                config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
            }));
            assert!(fallo.is_err());
            Gen { config, tree }.destruir(orden);
            sonda.comprobar_libre(&format!("c19 ruta={en_ruta} {orden:?}"));
        }
    }
}

#[test]
fn c20_una_app_configurada_y_nunca_montada() {
    let _lock = lock();
    for con_nav in [false, true] {
        let vivos = Rc::new(Cell::new(0));
        let recurso = Testigo::new(&vivos);
        let app = if con_nav {
            // La ruta captura su propio navegador, como en cualquier app real.
            let nav = Navigator::new();
            let interno = nav.clone();
            nav.route("a", move |_, _| {
                let _ = &recurso;
                interno.push("a");
            });
            nav.start("a");
            App::new("nunca").navigator(nav)
        } else {
            App::new("nunca").root(move |_| drop(recurso))
        };
        drop(ui::app::config(app));
        assert_eq!(vivos.get(), 0, "con_nav={con_nav}");
    }
}

// ------------------------------------------------- ciclos propios del motor

#[test]
fn una_ruta_que_captura_su_navigator_no_retiene_la_app() {
    en_cada_orden("ruta con nav", |sonda| {
        let nav = Navigator::new();
        let (interno, vista) = (nav.clone(), sonda.vista());
        let recurso = Testigo::new(&sonda.vivos);
        nav.route("a", move |ui, params| {
            let _ = &recurso;
            vista(ui, params);
            let nav = interno.clone();
            ui.scope().on_cleanup(move || {
                let _ = nav.pop();
            });
        });
        nav.start("a");
        let mut app = Gen::new(app(&nav));
        app.frame();
        app
    });
}

#[test]
fn un_componente_que_resuelve_el_navigator_no_retiene_la_app() {
    en_cada_orden("contexto", |sonda| {
        let (nav, vista) = (Navigator::new(), sonda.vista());
        nav.route("a", move |ui, params| {
            vista(ui, params);
            let store = ui.context_store().cloned().expect("la app provee uno");
            let nav = store.resolve::<Navigator>().expect("la app provee el suyo");
            ui.scope().on_cleanup(move || drop((nav, store)));
        });
        nav.start("a");
        let mut app = Gen::new(app(&nav));
        app.frame();
        // La segunda página confirma que el contexto sobrevive al montaje.
        nav.push("a");
        app.frame();
        assert_eq!(nav.stack().get().len(), 2);
        app
    });
}

/// El ciclo original: el `Navigator` guarda el contexto y este lo provee. Aquí
/// se observa el contexto mismo, aunque las páginas ya se hayan liberado.
#[test]
fn el_contexto_de_la_app_se_libera_aunque_quede_un_navigator_fuera() {
    let _lock = lock();
    for externo in [false, true] {
        for orden in ORDENES {
            let vivos = Rc::new(Cell::new(0));
            let nav = Navigator::new();
            let provisto = Rc::clone(&vivos);
            nav.route("a", move |ui, _| {
                let valor = Rc::new(Testigo::new(&provisto));
                ui.context_store().unwrap().provide(valor);
            });
            nav.start("a");
            let mut app = Gen::new(app(&nav));
            let fuera = externo.then(|| nav.clone());
            drop(nav);
            app.frame();
            assert_eq!(vivos.get(), 1);
            app.destruir(orden);
            assert_eq!(vivos.get(), 0, "externo={externo} {orden:?}");
            drop(fuera);
        }
    }
}

// ------------------------------------------------------------- generaciones

#[test]
fn cien_generaciones_no_acumulan_nada() {
    let _lock = lock();
    let sonda = Sonda::default();
    SONDA.with(|actual| *actual.borrow_mut() = sonda.clone());
    let externa = Signal::new(0);
    for generacion in 0..100 {
        let nav = navegador(&sonda, 2);
        let suscrita = externa.clone();
        nav.route("pedidos", move |ui, _| {
            ui.scope().own_subscription(suscrita.subscribe(|_| {}));
            vista_compuesta(ui);
        });
        let registro = RestorationRegistry::new(Config::new("ciclo"));
        let mut app = Gen::new(app(&nav).restoration(registro));
        app.frame();
        nav.push("pedidos");
        nav.push("p1");
        app.frame();
        assert_eq!(externa.subscriber_count(), 1);
        app.destruir(ORDENES[generacion % 2]);
        sonda.comprobar_libre(&format!("generación {generacion}"));
        assert_eq!(externa.subscriber_count(), 0);
    }
    SONDA.with(|actual| *actual.borrow_mut() = Sonda::default());
}
