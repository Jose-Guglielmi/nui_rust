//! Restauración en memoria entre generaciones, con `App`, `Scope`,
//! `Navigator`, `view!` y `Signal` reales. Corre igual en debug y en release:
//! la identidad no puede depender de `debug_assertions`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::tree::{WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Registration, RestorationRegistry, Snapshot, StableKey};
use ui::{Scope, UiContext};

const SECRET: &str = "QA_SECRET_013C_ÑÁ🔑";

/// La cola de notificaciones es global: las pruebas no la comparten.
static LOCK: Mutex<()> = Mutex::new(());

/// Señales que montó la generación actual, por nombre.
#[derive(Clone, Default)]
struct Probe(Rc<RefCell<BTreeMap<String, Signal<i32>>>>);

impl Probe {
    fn add(&self, name: impl Into<String>, signal: &Signal<i32>) {
        self.0.borrow_mut().insert(name.into(), signal.clone());
    }

    fn at(&self, name: &str) -> Signal<i32> {
        self.0.borrow()[name].clone()
    }

    fn values(&self) -> Vec<(String, i32)> {
        (self.0.borrow().iter())
            .map(|(name, signal)| (name.clone(), signal.get()))
            .collect()
    }

    /// Asigna un valor distinto a cada señal y lo devuelve.
    fn fill(&self, from: i32) -> Vec<(String, i32)> {
        for (offset, signal) in self.0.borrow().values().enumerate() {
            signal.set(from + offset as i32);
        }
        self.values()
    }
}

/// Una generación de la app.
struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    nav: Option<Navigator>,
    scope: Scope,
}

fn config() -> Config {
    Config::new("pedidos")
}

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn start(registry: RestorationRegistry, app: App, nav: Option<Navigator>) -> Gen {
    let mut config = ui::app::config(app.restoration(registry.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut started = Gen {
        config,
        tree,
        registry,
        nav,
        scope: Scope::new(),
    };
    if started.nav.is_some() {
        started.frame();
    }
    started
}

/// App de una sola vista.
fn view(
    snapshot: Option<Snapshot>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let registry = RestorationRegistry::new(config());
    if let Some(snapshot) = snapshot {
        registry.load(snapshot).unwrap();
    }
    view_in(registry, root)
}

fn view_in(
    registry: RestorationRegistry,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let scope = Rc::new(RefCell::new(None));
    let out = Rc::clone(&scope);
    let app = App::new("Pedidos").root(move |ui| {
        *out.borrow_mut() = Some(ui.scope().clone());
        root(ui);
    });
    let mut started = start(registry, app, None);
    started.scope = scope.take().unwrap();
    started
}

impl Gen {
    fn frame(&mut self) -> bool {
        let again = self.tick();
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        again
    }

    fn tick(&mut self) -> bool {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default())
    }

    fn drain(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn capture(&self) -> Snapshot {
        self.registry.capture().expect("generación abierta")
    }

    /// Captura y destruye la app entera.
    fn finish(mut self) -> Snapshot {
        let snapshot = self.capture();
        self.scope.dismount(&mut self.tree);
        drop(self);
        snapshot
    }

    fn nav(&self) -> &Navigator {
        self.nav.as_ref().unwrap()
    }

    /// `(ruta, parámetros, instancia)` de la pila. Reconstruirla es tarea del
    /// arnés: la restauración del navegador es de una fase posterior.
    fn pages(&self, params: &str) -> Vec<(String, String, u64)> {
        (self.nav().stack().get().into_iter())
            .zip(self.nav().page_instances())
            .map(|(name, instance)| (name, params.to_string(), instance))
            .collect()
    }
}

/// Registra `nombre` en el scope actual y lo publica en la sonda.
fn field(ui: &UiContext<'_>, probe: &Probe, name: &str, id: &str) -> Registration {
    let signal = Signal::new(0);
    probe.add(name, &signal);
    let result = restore::value(ui, id, &signal);
    // Como en una app real, la señal vive mientras viva su vista.
    ui.scope().on_cleanup(move || drop(signal));
    result
}

thread_local! {
    static PROBE: RefCell<Probe> = RefCell::default();
}

fn install_probe() -> Probe {
    let probe = Probe::default();
    PROBE.with(|current| *current.borrow_mut() = probe.clone());
    probe
}

fn current_probe() -> Probe {
    PROBE.with(|current| current.borrow().clone())
}

#[ui::component]
fn Direccion(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    for id in ["calle", "ciudad"] {
        let result = field(ui, &current_probe(), &format!("{nombre}/{id}"), id);
        assert_eq!(result, Registration::Registered);
    }
    ui::view!(ui => Text { key: "direccion", text: { nombre.clone() } })
}

#[ui::component]
fn Cliente(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let (envio, factura) = (format!("{nombre}/envio"), format!("{nombre}/factura"));
    ui::view!(ui => Column {
        key: "cliente",
        Direccion { key: "envio", nombre: { envio.clone() } }
        Direccion { key: "factura", nombre: { factura.clone() } }
    })
}

// --------------------------------------------------------------- activación

#[test]
fn una_app_sin_restauracion_no_cambia() {
    let _lock = lock();
    let probe = install_probe();
    let result = Rc::new(Cell::new(None));
    let (out, inner) = (Rc::clone(&result), probe.clone());
    let mut config = ui::app::config(App::new("Pedidos").root(move |ui| {
        assert!(restore::registry(ui).is_none());
        out.set(Some(field(ui, &inner, "tab", "tab")));
        restore::forget(ui.scope());
        let _ = ui::view!(ui => Column {
            key: "raiz",
            Text { key: "t", text: "hola" }
        });
    }));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    assert_eq!(result.get(), Some(Registration::Disabled));
    let again = config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    assert!(!again, "sin trabajo no pide frames");
    assert_eq!(probe.values(), [("tab".to_string(), 0)]);
}

#[test]
fn un_registro_vacio_captura_y_carga_nada() {
    let _lock = lock();
    let first = view(None, |_| {});
    assert!(stats_of(&first).registered == 0);
    let snapshot = first.finish();
    assert!(snapshot.is_empty());
    let mut second = view(Some(snapshot), |_| {});
    assert!(!second.frame());
    assert_eq!(stats_of(&second).pending, 0);
}

fn stats_of(app: &Gen) -> restore::Stats {
    app.registry.stats()
}

#[test]
fn basta_la_configuracion_para_activarla() {
    let _lock = lock();
    let registry = Rc::new(RefCell::new(None));
    let out = Rc::clone(&registry);
    // También a través de `lazy`.
    let mut config = ui::app::config(App::new("Pedidos").lazy(move |app| {
        app.restoration(config()).root(move |ui| {
            *out.borrow_mut() = restore::registry(ui);
        })
    }));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let registry = registry.take().expect("registro activo");
    assert!(registry.capture().is_some());
    // Destruir la app termina la generación aunque quede un handle.
    drop(config);
    assert!(registry.capture().is_none());
}

#[test]
fn dos_apps_no_comparten_registro() {
    let _lock = lock();
    let registry = RestorationRegistry::new(config());
    let app = |registry: &RestorationRegistry, out: &Rc<Cell<Option<bool>>>| {
        let out = Rc::clone(out);
        let mut config = ui::app::config(
            App::new("P")
                .restoration(registry.clone())
                .root(move |ui| out.set(Some(restore::registry(ui).is_some()))),
        );
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        (config, tree)
    };
    let (first, second) = (Rc::default(), Rc::default());
    let one = app(&registry, &first);
    let two = app(&registry, &second);
    assert_eq!((first.get(), second.get()), (Some(true), Some(false)));
    // La segunda, rechazada, no cierra la generación de la primera.
    drop(two);
    assert!(registry.capture().is_some());
    drop(one);
    assert!(registry.capture().is_none());
}

// ------------------------------------------------------- ciclo entre apps

#[test]
fn un_valor_pasa_de_una_app_destruida_a_otra_nueva() {
    let _lock = lock();
    let tabs: Rc<RefCell<Vec<Signal<usize>>>> = Rc::default();
    let app = |snapshot| {
        let out = Rc::clone(&tabs);
        view(snapshot, move |ui| {
            let tab = Signal::new(0_usize);
            assert_eq!(
                restore::value(ui, "selected_tab", &tab),
                Registration::Registered
            );
            out.borrow_mut().push(tab);
        })
    };
    let first = app(None);
    tabs.borrow()[0].set(3);
    let snapshot = first.finish();
    let old = tabs.borrow_mut().remove(0).downgrade();
    assert!(old.upgrade().is_none(), "nada retiene la señal anterior");

    let second = app(Some(snapshot));
    // Restaurada al terminar el montaje, antes del primer frame.
    assert_eq!(tabs.borrow()[0].get(), 3);
    let stats = stats_of(&second);
    assert_eq!((stats.restored, stats.pending), (1, 0));
}

#[test]
fn cada_tipo_y_cada_nombre_conservan_su_valor() {
    let _lock = lock();
    #[derive(Clone)]
    struct Model {
        open: Signal<bool>,
        tab: Signal<u32>,
        offset: Signal<i64>,
        filter: Signal<String>,
        selected: Signal<Option<u64>>,
        business: Signal<u32>,
    }
    let app = |snapshot| {
        let out = Rc::new(RefCell::new(None));
        let inner = Rc::clone(&out);
        let started = view(snapshot, move |ui| {
            let model = Model {
                open: Signal::new(false),
                tab: Signal::new(0),
                offset: Signal::new(0),
                filter: Signal::new(String::new()),
                selected: Signal::new(None),
                business: Signal::new(100),
            };
            restore::value(ui, "open", &model.open);
            restore::value(ui, "tab", &model.tab);
            restore::value(ui, "offset", &model.offset);
            restore::value(ui, "filter", &model.filter);
            restore::value(ui, "selected", &model.selected);
            *inner.borrow_mut() = Some(model);
        });
        (started, out.take().unwrap())
    };
    let (first, model) = app(None);
    model.open.set(true);
    model.tab.set(2);
    model.offset.set(-40);
    model.filter.set("ñandú |/%".into());
    model.selected.set(Some(u64::MAX));
    model.business.set(999);
    let (_second, next) = app(Some(first.finish()));
    assert!(next.open.get());
    assert_eq!(next.tab.get(), 2);
    assert_eq!(next.offset.get(), -40);
    assert_eq!(next.filter.get(), "ñandú |/%");
    assert_eq!(next.selected.get(), Some(u64::MAX));
    assert_eq!(next.business.get(), 100, "no se registró: no participa");
}

#[test]
fn el_estado_sobrevive_a_generaciones_consecutivas() {
    let _lock = lock();
    let mut snapshot = None;
    for generation in 0..100 {
        let probe = install_probe();
        let inner = probe.clone();
        let app = view(snapshot.take(), move |ui| {
            field(ui, &inner, "v", "v");
            let _ = ui::view!(ui => Column {
                key: "raiz",
                Cliente { key: "a", nombre: "a" }
                Cliente { key: "b", nombre: "b" }
            });
        });
        let stats = stats_of(&app);
        assert_eq!(stats.active, 9, "generación {generation}");
        if generation > 0 {
            assert_eq!(stats.restored, 9);
            let expected = (0..9).map(|offset| generation * 10 + offset);
            assert!(probe.values().into_iter().map(|(_, v)| v).eq(expected));
        }
        probe.fill((generation + 1) * 10);
        let weak = probe.at("v").downgrade();
        let next = app.finish();
        assert_eq!(next.len(), 9, "la captura no crece");
        drop((probe, install_probe()));
        assert!(weak.upgrade().is_none());
        snapshot = Some(next);
    }
}

// ---------------------------------------------------------------- identidad

/// Todas las estructuras que deben distinguirse, en una vista.
fn structure(probe: Probe) -> impl for<'a> FnOnce(&mut UiContext<'a>) + 'static {
    move |ui| {
        field(ui, &probe, "raiz", "v");
        for key in ["uno", "dos"] {
            ui.with_key(key, |ui| {
                field(ui, &probe, key, "v");
                ui.with_key("uno", |ui| {
                    field(ui, &probe, &format!("{key}/uno"), "v");
                })
                .unwrap();
            })
            .unwrap();
        }
        let _ = ui::view!(ui => Column {
            key: "col",
            Cliente { key: "titular", nombre: "titular" }
            Cliente { key: "conyuge", nombre: "conyuge" }
        });
    }
}

#[test]
fn la_identidad_distingue_padres_hermanos_y_anidados() {
    let _lock = lock();
    let probe = install_probe();
    let first = view(None, structure(probe.clone()));
    let expected = probe.fill(1);
    assert_eq!(expected.len(), 13);
    let snapshot = first.finish();
    let probe = install_probe();
    let _second = view(Some(snapshot), structure(probe.clone()));
    assert_eq!(probe.values(), expected);
}

#[derive(Clone, PartialEq)]
struct Pedido {
    id: String,
    numero: i32,
}

fn pedidos(ids: &[&str]) -> Vec<Pedido> {
    ids.iter()
        .enumerate()
        .map(|(numero, id)| Pedido {
            id: (*id).to_string(),
            numero: numero as i32,
        })
        .collect()
}

#[test]
fn las_filas_con_clave_textual_declarada_siguen_a_su_elemento() {
    let _lock = lock();
    const A: &str = "8c1f0f7e-5d1c-4f0e-9a57-0d5f6f0f2b11";
    const B: &str = "8c1f0f7e-5d1c-4f0e-9a57-0d5f6f0f2b12";
    const C: &str = "8c1f0f7e-5d1c-4f0e-9a57-0d5f6f0f2b13";
    let app = |snapshot, ids: &[&str]| {
        let probe = install_probe();
        let lista = Signal::new(pedidos(ids));
        let started = view(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "lista",
                for pedido in lista, key = StableKey::new(pedido.id.as_str()) {
                    Direccion { key: "fila", nombre: { pedido.id.clone() } }
                }
            });
        });
        (started, probe)
    };
    let (first, probe) = app(None, &[A, B]);
    let saved: BTreeMap<_, _> = probe.fill(1).into_iter().collect();
    let snapshot = first.finish();
    // Otro orden, una fila nueva en medio.
    let (second, probe) = app(Some(snapshot), &[B, C, A]);
    for (name, value) in probe.values() {
        assert_eq!(value, saved.get(&name).copied().unwrap_or(0), "{name}");
    }
    assert_eq!(stats_of(&second).restored, 4);
}

#[test]
fn una_clave_textual_no_declarada_no_sale_del_proceso() {
    let _lock = lock();
    let app = |snapshot, id: &'static str| {
        let probe = Probe::default();
        let inner = probe.clone();
        let lista = Signal::new(pedidos(&[id]));
        let started = view(snapshot, move |ui| {
            ui::__view::mount_view_for(
                ui,
                &lista,
                |pedido: &Pedido| pedido.id.clone(),
                move |ui, pedido| {
                    let result = field(ui, &inner, "fila", "v");
                    assert_eq!(result, Registration::Unstable);
                    // Nombrar un nivel no basta: en la fila de otra persona
                    // daría la misma ruta.
                    let nested = ui
                        .with_key("total", |ui| field(ui, &inner, "total", "v"))
                        .unwrap();
                    assert_eq!(nested, Registration::Unstable);
                    ui.text(pedido.numero.to_string()).mount().id()
                },
            );
        });
        (started, probe)
    };
    let (first, probe) = app(None, "persona-a@ejemplo.test");
    probe.fill(5);
    let snapshot = first.finish();
    assert!(snapshot.is_empty());
    let (_second, probe) = app(Some(snapshot), "persona-b@ejemplo.test");
    assert!(probe.values().iter().all(|(_, value)| *value == 0));
}

#[test]
fn dos_listas_del_mismo_scope_se_distinguen_con_una_clave() {
    let _lock = lock();
    let app = |snapshot, separate: bool| {
        let probe = Probe::default();
        let inner = probe.clone();
        let started = view(snapshot, move |ui| {
            for name in ["pedidos", "notas"] {
                let (inner, lista) = (inner.clone(), Signal::new(vec![1_u32, 2]));
                let mount = |ui: &mut UiContext<'_>| {
                    ui::__view::mount_view_for(
                        ui,
                        &lista,
                        |id| *id,
                        move |ui, id| {
                            field(ui, &inner, &format!("{name}{id}"), "v");
                            ui.text("fila").mount().id()
                        },
                    );
                };
                if separate {
                    ui.with_key(name, |ui| mount(ui)).unwrap();
                } else {
                    mount(ui);
                }
            }
        });
        (started, probe)
    };
    let (first, probe) = app(None, false);
    probe.fill(1);
    // Una lista sin identidad ni siquiera llega a ser ambigua.
    assert_eq!(stats_of(&first).unstable, 4);
    assert!(first.finish().is_empty(), "iguales: no se transfiere nada");

    let (first, probe) = app(None, true);
    let expected = probe.fill(1);
    let (_second, probe) = app(Some(first.finish()), true);
    assert_eq!(probe.values(), expected);
}

// --------------------------------------------------------------- navegación

fn with_pages(snapshot: Option<Snapshot>, pages: Vec<(String, String, u64)>) -> (Gen, Probe) {
    let probe = install_probe();
    let nav = Navigator::new();
    let count = Rc::new(Cell::new(0));
    let inner = probe.clone();
    nav.route("pedido", move |ui, params| {
        let number = count.replace(count.get() + 1);
        assert_eq!(params, "7");
        field(ui, &inner, &format!("p{number}"), "nota");
        let nombre = format!("p{number}");
        let _ = ui::view!(ui => Column {
            key: "pedido",
            Cliente { key: "cliente", nombre: { nombre.clone() } }
        });
    });
    // Desde 013-E los parámetros de una ruta solo se guardan con autorización.
    nav.restore_with("pedido", |params| Some(params.to_owned()));
    if pages.is_empty() {
        nav.push_with("pedido", "7");
    } else {
        nav.restore_pages(pages);
    }
    let registry = RestorationRegistry::new(config());
    if let Some(snapshot) = snapshot {
        registry.load(snapshot).unwrap();
    }
    let app = App::new("Pedidos").navigator(nav.clone());
    (start(registry, app, Some(nav)), probe)
}

#[test]
fn dos_paginas_iguales_conservan_cada_una_lo_suyo() {
    let _lock = lock();
    let (mut first, probe) = with_pages(None, Vec::new());
    first.nav().push_with("pedido", "7");
    first.frame();
    let expected = probe.fill(1);
    assert_eq!(expected.len(), 10);
    let pages = first.pages("7");
    assert_ne!(pages[0].2, pages[1].2);
    let snapshot = first.capture();
    drop((first, probe));

    let (mut second, probe) = with_pages(Some(snapshot), pages.clone());
    assert_eq!(probe.values(), expected);
    // Una página nueva no hereda nada ni repite instancia.
    second.nav().push_with("pedido", "7");
    second.frame();
    assert_eq!(probe.at("p2").get(), 0);
    let instances = second.nav().page_instances();
    assert!(instances[2] > pages[1].2);
}

#[test]
fn una_instancia_restaurada_del_futuro_no_se_repite() {
    let _lock = lock();
    // El reloj retrocedió entre ejecuciones.
    let future = u64::MAX / 2;
    let pages = vec![("pedido".to_string(), "7".to_string(), future)];
    let (mut app, _probe) = with_pages(None, pages);
    app.nav().push_with("pedido", "7");
    app.frame();
    assert_eq!(app.nav().page_instances(), [future, future + 1]);
}

#[test]
fn cerrar_una_pagina_descarta_lo_que_esperaba() {
    let _lock = lock();
    let (mut first, probe) = with_pages(None, Vec::new());
    first.nav().push_with("pedido", "7");
    first.frame();
    probe.fill(1);
    let pages = first.pages("7");
    let snapshot = first.capture();
    drop((first, probe));

    // Solo vuelve la primera: lo de la segunda espera.
    let (mut second, _) = with_pages(Some(snapshot), pages[..1].to_vec());
    assert_eq!(stats_of(&second).pending, 5);
    assert_eq!(
        second.capture().len(),
        10,
        "una pantalla sin abrir no se pierde"
    );
    second.nav().restore_pages(pages.clone());
    second.frame();
    assert!(second.nav().pop());
    second.frame();
    assert_eq!(stats_of(&second).pending, 0);
    assert_eq!(second.nav().page_instances().len(), 1);
    let last = second.capture();
    let (third, probe) = with_pages(Some(last), pages);
    assert!(probe.values()[5..].iter().all(|(_, value)| *value == 0));
    drop(third);
}

#[test]
fn una_pagina_cerrada_no_deja_valores_sin_destino() {
    let _lock = lock();
    let app = |snapshot: Option<Snapshot>, pages: Vec<(String, String, u64)>, full: bool| {
        let (nav, probe) = (Navigator::new(), Probe::default());
        let inner = probe.clone();
        nav.route("pedido", move |ui, _| {
            // El formulario solo existe en algunas generaciones.
            if full {
                field(ui, &inner, "nota", "nota");
            }
        });
        nav.restore_pages(pages);
        let registry = RestorationRegistry::new(config());
        if let Some(snapshot) = snapshot {
            registry.load(snapshot).unwrap();
        }
        let app = App::new("Pedidos").navigator(nav.clone());
        (start(registry, app, Some(nav)), probe)
    };
    let pages: Vec<_> = [1, 2]
        .map(|instance| ("pedido".to_string(), String::new(), instance))
        .into();
    let (first, probe) = app(None, pages.clone(), true);
    probe.at("nota").set(5);
    let (mut second, _) = app(Some(first.capture()), pages.clone(), false);
    assert_eq!(stats_of(&second).pending, 2);
    assert!(second.nav().pop());
    second.frame();
    assert_eq!(stats_of(&second).pending, 1, "solo olvida lo de su página");
    // La sonda conserva la última página montada: la cerrada.
    let (_third, probe) = app(Some(second.capture()), pages, true);
    assert_eq!(probe.at("nota").get(), 0);
}

// ------------------------------------------------- montaje tardío y edición

/// Vista con un formulario condicional.
fn conditional(snapshot: Option<Snapshot>, visible: bool) -> (Gen, Probe, Signal<bool>) {
    let probe = install_probe();
    let open = Signal::new(visible);
    let shown = open.clone();
    let app = view(snapshot, move |ui| {
        let _ = ui::view!(ui => Column {
            key: "raiz",
            if shown {
                Direccion { key: "extra", nombre: "extra" }
            }
        });
    });
    (app, probe, open)
}

#[test]
fn un_componente_condicional_recibe_lo_suyo_al_aparecer() {
    let _lock = lock();
    let (first, probe, _open) = conditional(None, true);
    let expected = probe.fill(1);
    let (mut second, probe, open) = conditional(Some(first.finish()), false);
    // Sin frames ni destino el valor espera, sin pedir trabajo.
    assert!(!second.tick());
    assert_eq!(stats_of(&second).pending, 2);
    assert_eq!(second.capture().len(), 2);
    open.set(true);
    second.drain();
    assert!(!second.tick());
    assert_eq!(probe.values(), expected);
    // Al ocultarlo y mostrarlo otra vez empieza limpio: ya se consumió.
    open.set(false);
    second.frame();
    assert_eq!(stats_of(&second).active, 0);
    open.set(true);
    second.frame();
    second.frame();
    assert!(probe.values().iter().all(|(_, value)| *value == 0));
    assert_eq!(stats_of(&second).restored, 2);
}

#[test]
fn desmontar_antes_de_asentar_no_pierde_el_valor() {
    let _lock = lock();
    let (first, probe, _open) = conditional(None, true);
    let expected = probe.fill(1);
    let (mut second, probe, open) = conditional(Some(first.finish()), false);
    open.set(true);
    second.drain();
    let hidden = probe.at("extra/calle");
    open.set(false);
    second.drain();
    assert!(!second.tick());
    assert_eq!(hidden.get(), 0);
    assert_eq!(stats_of(&second).pending, 2);
    open.set(true);
    second.frame();
    second.frame();
    assert_eq!(probe.values(), expected);
}

#[test]
fn cargar_despues_de_montar_respeta_lo_editado() {
    let _lock = lock();
    let app = || {
        let probe = install_probe();
        let inner = probe.clone();
        let started = view(None, move |ui| {
            field(ui, &inner, "a", "a");
            field(ui, &inner, "b", "b");
        });
        (started, probe)
    };
    let (first, probe) = app();
    probe.fill(10);
    let snapshot = first.finish();
    let (mut second, probe) = app();
    probe.at("a").set(77);
    second.registry.load(snapshot).unwrap();
    assert_eq!(probe.at("b").get(), 0, "espera a un punto seguro");
    second.frame();
    assert_eq!(probe.at("a").get(), 77);
    assert_eq!(probe.at("b").get(), 11);
    let stats = stats_of(&second);
    assert_eq!((stats.restored, stats.superseded, stats.pending), (1, 1, 0));
    // Editar y volver al valor inicial también es una edición.
    probe.at("b").set(0);
    second.frame();
    assert_eq!(probe.at("b").get(), 0);
}

// --------------------------------------------------------------- ambigüedad

#[test]
fn una_identidad_repetida_no_recibe_nada_y_no_afecta_a_las_demas() {
    let _lock = lock();
    let app = |snapshot, copies: usize| {
        let probe = Probe::default();
        let inner = probe.clone();
        let scopes: Rc<RefCell<Vec<Scope>>> = Rc::default();
        let out = Rc::clone(&scopes);
        let started = view(snapshot, move |ui| {
            field(ui, &inner, "sano", "sano");
            for copy in 0..copies {
                ui.with_key("gemelo", |ui| {
                    field(ui, &inner, &format!("g{copy}"), "v");
                    out.borrow_mut().push(ui.scope().clone());
                })
                .unwrap();
            }
        });
        (started, probe, scopes)
    };
    let (first, probe, _) = app(None, 1);
    probe.at("g0").set(5);
    probe.at("sano").set(6);
    let (mut second, probe, scopes) = app(Some(first.finish()), 2);
    assert_eq!(probe.at("g0").get(), 0);
    assert_eq!(probe.at("g1").get(), 0);
    assert_eq!(probe.at("sano").get(), 6);
    let stats = stats_of(&second);
    assert_eq!((stats.ambiguous, stats.discarded, stats.pending), (1, 1, 0));
    // Lo editado mientras es ambiguo queda fuera de la captura, sin borrarse.
    probe.at("g0").set(8);
    assert_eq!(second.capture().len(), 1);
    assert_eq!(probe.at("g0").get(), 8);
    // Sin el duplicado, la que queda vuelve a participar con su valor vivo. Lo
    // descartado no reaparece.
    let mut twin = scopes.borrow()[1].clone();
    twin.dismount(&mut second.tree);
    second.frame();
    assert_eq!(probe.at("g0").get(), 8);
    let (_third, probe, _) = app(Some(second.finish()), 1);
    assert_eq!(probe.at("g0").get(), 8);
}

#[test]
fn un_duplicado_tardio_no_revierte_lo_ya_restaurado() {
    let _lock = lock();
    let app = |snapshot| {
        let probe = Probe::default();
        let inner = probe.clone();
        let started = view(snapshot, move |ui| {
            field(ui, &inner, "a", "v");
        });
        (started, probe)
    };
    let (first, probe) = app(None);
    probe.at("a").set(5);
    let (mut second, probe) = app(Some(first.finish()));
    let late = Signal::new(0);
    let root = second.tree.root().unwrap();
    let scope = second.scope.clone();
    let ui = UiContext::new(&mut second.tree, &scope, root).unwrap();
    assert_eq!(restore::value(&ui, "v", &late), Registration::Ambiguous);
    second.frame();
    assert_eq!((probe.at("a").get(), late.get()), (5, 0));
    assert!(second.capture().is_empty());
}

#[test]
fn una_senal_compartida_con_una_identidad_o_con_dos() {
    let _lock = lock();
    let app = |snapshot| {
        let signal = Signal::new(0);
        let inner = signal.clone();
        let started = view(snapshot, move |ui| {
            // Misma señal, misma identidad: un solo valor.
            assert_eq!(restore::value(ui, "v", &inner), Registration::Registered);
            assert_eq!(
                restore::value(ui, "v", &inner.clone()),
                Registration::Registered
            );
            // Misma señal con otra identidad: participa en ambas.
            ui.with_key("otro", |ui| {
                restore::value(ui, "v", &inner);
            })
            .unwrap();
        });
        (started, signal)
    };
    let (first, signal) = app(None);
    signal.set(4);
    let snapshot = first.finish();
    assert_eq!(snapshot.len(), 2);
    let (second, signal) = app(Some(snapshot));
    assert_eq!(signal.get(), 4);
    let stats = stats_of(&second);
    // La primera la escribe; para la segunda ya cambió.
    assert_eq!((stats.restored, stats.superseded), (1, 1));
    assert_eq!(stats.ambiguous, 0);
}

// -------------------------------------------------------------- sensibilidad

fn text_app(
    snapshot: Option<Snapshot>,
    prepare: impl FnOnce(&Signal<String>) + 'static,
    after: impl FnOnce(&Signal<String>) + 'static,
) -> (Gen, Signal<String>, Registration) {
    let signal = Signal::new(String::new());
    let (inner, out) = (signal.clone(), Rc::new(Cell::new(None)));
    let result = Rc::clone(&out);
    let started = view(snapshot, move |ui| {
        prepare(&inner);
        result.set(Some(restore::value(ui, "texto", &inner)));
        after(&inner);
    });
    (started, signal, out.get().unwrap())
}

fn secret_snapshot() -> Snapshot {
    let (app, signal, _) = text_app(None, |_| {}, |_| {});
    signal.set(SECRET.into());
    app.finish()
}

#[test]
fn una_senal_sensible_no_se_captura_ni_recibe_valores() {
    let _lock = lock();
    // Marcada antes, mediante un clon.
    let (app, signal, result) = text_app(
        Some(secret_snapshot()),
        |signal| signal.clone().mark_sensitive(),
        |_| {},
    );
    assert_eq!(result, Registration::Sensitive);
    assert_eq!(signal.get(), "");
    assert_eq!(stats_of(&app).pending, 0, "el pendiente se elimina");
    signal.set(SECRET.into());
    assert!(app.finish().is_empty());

    // Marcada después de registrarse y antes de asentar.
    let (app, signal, result) = text_app(Some(secret_snapshot()), |_| {}, Signal::mark_sensitive);
    assert_eq!(result, Registration::Registered);
    assert_eq!(signal.get(), "");
    let stats = stats_of(&app);
    assert_eq!((stats.restored, stats.sensitive, stats.pending), (0, 1, 0));
    assert!(app.finish().is_empty());

    // Marcada después de una captura: la siguiente ya no la incluye.
    let (app, signal, _) = text_app(None, |_| {}, |_| {});
    signal.set(SECRET.into());
    assert_eq!(app.capture().len(), 1);
    signal.mark_sensitive();
    assert!(app.capture().is_empty());
    assert_eq!(signal.get(), SECRET, "el valor vivo no se toca");
}

#[test]
fn un_editor_protegido_excluye_la_senal_que_enlaza() {
    let _lock = lock();
    let app = |snapshot, secure: bool| {
        let signal = Signal::new(String::new());
        let inner = signal.clone();
        let started = view(snapshot, move |ui| {
            restore::value(ui, "clave", &inner);
            let (a, b) = (inner.clone(), inner.clone());
            // La misma señal en dos controles; solo uno la protege.
            if secure {
                let _ = ui::view!(ui => Column {
                    key: "raiz",
                    TextField { key: "visible", text: bind(a) }
                    TextField { key: "clave", text: bind(b), secure: true }
                });
            } else {
                let _ = ui::view!(ui => Column {
                    key: "raiz",
                    TextField { key: "visible", text: bind(a) }
                    TextField { key: "clave", text: bind(b) }
                });
            }
        });
        (started, signal)
    };
    let (first, signal) = app(None, false);
    signal.set(SECRET.into());
    let snapshot = first.finish();
    // El valor y el cursor de cada editor (013-G); el texto viaja una vez.
    assert_eq!(snapshot.len(), 3);
    let (second, signal) = app(Some(snapshot), true);
    assert!(signal.is_sensitive());
    assert_eq!(signal.get(), "");
    signal.set(SECRET.into());
    assert!(second.finish().is_empty());
}

// ------------------------------------------------ dueños e invalidación

#[test]
fn el_estado_de_una_cuenta_no_llega_a_otra() {
    let _lock = lock();
    let app = |owner: &str, snapshot: Option<Snapshot>| {
        let registry = RestorationRegistry::new(config().owner(owner));
        let loaded = snapshot.map(|snapshot| registry.load(snapshot));
        let probe = Probe::default();
        let inner = probe.clone();
        let started = view_in(registry, move |ui| {
            field(ui, &inner, "v", "v");
        });
        (started, probe, loaded)
    };
    let (first, probe, _) = app("a", None);
    probe.fill(5);
    let (second, probe, loaded) = app("b", Some(first.capture()));
    assert_eq!(loaded, Some(Err(restore::LoadError::OtherOwner)));
    assert_eq!(probe.at("v").get(), 0);
    drop(second);

    // Cambio de sesión con la interfaz de A todavía montada.
    let (mut session, probe, _) = app("a", Some(first.capture()));
    assert_eq!(probe.at("v").get(), 5);
    session.registry.change_owner("b");
    assert!(
        session.capture().is_empty(),
        "lo de A no se captura como de B"
    );
    assert_eq!(stats_of(&session).invalidated, 1);
    assert_eq!(
        session.registry.load(first.capture()),
        Err(restore::LoadError::OtherOwner)
    );
    // Lo que se registra después pertenece a B.
    let root = session.tree.root().unwrap();
    let fresh = Signal::new(1);
    let scope = session.scope.clone();
    let ui = UiContext::new(&mut session.tree, &scope, root).unwrap();
    assert_eq!(restore::value(&ui, "v", &fresh), Registration::Registered);
    let (_, probe, loaded) = app("b", Some(session.capture()));
    assert_eq!(loaded, Some(Ok(())));
    assert_eq!(probe.at("v").get(), 1);
}

// -------------------------------------------------- reentrancia de callbacks

type Action = Rc<dyn Fn(&mut WidgetTree, i32)>;

thread_local! {
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

#[test]
fn un_valor_restaurado_puede_navegar_registrar_y_desmontar() {
    let _lock = lock();
    let app = |snapshot: Option<Snapshot>, pages: Vec<(String, String, u64)>| {
        let nav = Navigator::new();
        let probe = Probe::default();
        let log: Rc<RefCell<Vec<String>>> = Rc::default();
        let (inner, go, notes) = (probe.clone(), nav.clone(), Rc::clone(&log));
        nav.route("lista", move |ui, _| {
            let signal = Signal::new(0);
            inner.add("lista", &signal);
            restore::value(ui, "abierto", &signal);
            let (go, notes, inner) = (go.clone(), Rc::clone(&notes), inner.clone());
            let (scope, parent) = (ui.scope().clone(), ui.parent());
            let own = signal.clone();
            let action: Action = Rc::new(move |tree, value| {
                notes.borrow_mut().push(format!("valor {value}"));
                // Desmonta una rama recién registrada, registra, se modifica a
                // sí misma y navega.
                let late = Signal::new(0);
                let mut branch = scope.child();
                let ui = UiContext::new(tree, &branch, parent).unwrap();
                restore::value(&ui, "tardio", &late);
                branch.dismount(tree);
                let ui = UiContext::new(tree, &scope, parent).unwrap();
                restore::value(&ui, "tardio", &late);
                inner.add("tardio", &late);
                own.set(value + 100);
                go.push("detalle");
            });
            ACTION.with(|current| *current.borrow_mut() = Some(action));
            let text = ui.text("x").mount().id();
            // Las suscripciones cruzan hilos; la acción vive en el de la UI.
            let binding = engine::state::bind_with_fn(
                ui.tree_mut(),
                text,
                &signal,
                |tree, _, value: &i32| {
                    let action = ACTION.with(|current| current.borrow().clone());
                    if let Some(action) = action.filter(|_| (1..100).contains(value)) {
                        action(tree, *value);
                    }
                },
            );
            ui.scope().on_cleanup(move || drop(binding));
        });
        nav.route("detalle", |ui, _| {
            let _ = ui.text("detalle").mount();
        });
        if pages.is_empty() {
            nav.start("lista");
        } else {
            nav.restore_pages(pages);
        }
        let registry = RestorationRegistry::new(config());
        if let Some(snapshot) = snapshot {
            registry.load(snapshot).unwrap();
        }
        let app = App::new("Pedidos").navigator(nav.clone());
        (start(registry, app, Some(nav)), probe, log)
    };
    let (first, probe, _) = app(None, Vec::new());
    ACTION.with(|current| current.take());
    probe.at("lista").set(1);
    let (pages, snapshot) = (first.pages(""), first.capture());
    drop(first);
    let (mut second, probe, log) = app(Some(snapshot), pages);
    for _ in 0..6 {
        second.frame();
    }
    assert_eq!(*log.borrow(), ["valor 1"]);
    assert_eq!(probe.at("lista").get(), 101, "manda el cambio del callback");
    assert_eq!(second.nav().current().as_deref(), Some("detalle"));
    let stats = stats_of(&second);
    assert_eq!((stats.restored, stats.pending), (1, 0));
    assert!(!second.tick(), "no quedan frames encadenados");
    ACTION.with(|current| current.take());
}

#[test]
fn un_panic_al_montar_cierra_la_generacion() {
    let _lock = lock();
    let registry = RestorationRegistry::new(config());
    let held = registry.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut config = ui::app::config(App::new("P").restoration(registry).root(|ui| {
            restore::value(ui, "v", &Signal::new(0));
            panic!("fallo sintético del montaje");
        }));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
    }));
    assert!(result.is_err());
    assert!(held.capture().is_none());
    assert_eq!(held.stats().active, 0);
}

// -------------------------------------------------- convivencia con hot reload

/// El snapshot de `nui dev` y el registro quieren la misma señal: la escribe
/// solo `nui dev`.
#[cfg(debug_assertions)]
#[test]
fn hot_reload_es_el_dueno_de_las_senales_que_restaura() {
    let _lock = lock();
    let file = std::env::temp_dir().join(format!("nui-013c-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    ui::hot::reset_kept_state_for_test();
    unsafe {
        std::env::set_var("NUI_HOT_STATE_FILE", &file);
        std::env::set_var("NUI_DEV_SESSION", "013c");
    }
    let app = |snapshot, hot_first: bool| {
        let (shared, free) = (Signal::new(0), Signal::new(0));
        let (a, b) = (shared.clone(), free.clone());
        let started = view(snapshot, move |ui| {
            if hot_first {
                ui::hot::keep("compartida", &a);
            }
            restore::value(ui, "compartida", &a);
            restore::value(ui, "libre", &b);
            if !hot_first {
                ui::hot::keep("compartida", &a);
            }
        });
        (started, shared, free)
    };
    for hot_first in [true, false] {
        let (first, shared, free) = app(None, hot_first);
        shared.set(1);
        free.set(2);
        let snapshot = first.finish();
        // `nui dev` guarda un estado posterior a la captura.
        shared.set(3);
        assert!(ui::hot::save_kept_state() > 0);
        drop((shared, free));
        ui::hot::reset_kept_state_for_test();
        let (second, shared, free) = app(Some(snapshot), hot_first);
        assert_eq!(shared.get(), 3, "hot_first={hot_first}");
        assert_eq!(free.get(), 2, "el resto lo restaura el registro");
        let stats = stats_of(&second);
        assert_eq!((stats.restored, stats.superseded), (1, 1));
        drop((second, shared, free));
        ui::hot::reset_kept_state_for_test();
        let _ = std::fs::remove_file(&file);
    }
    unsafe {
        std::env::remove_var("NUI_HOT_STATE_FILE");
        std::env::remove_var("NUI_DEV_SESSION");
    }
}
