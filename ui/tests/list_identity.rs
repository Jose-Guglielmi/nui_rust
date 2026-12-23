//! P064: dos listas no intercambian el estado de sus filas aunque usen las
//! mismas claves y nunca estén pobladas a la vez.
//!
//! Con `App`, `Scope`, `view!`, `Navigator` y `Signal` reales, igual en debug y
//! en release. El valor de cada fila es distinto: un cruce se ve como el de otra.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::app::App;
use ui::list::KeyedList;
use ui::nav::Navigator;
use ui::restore::{self, Config, Registration, RestorationRegistry, Snapshot, StableKey};
use ui::{Scope, UiContext};

/// La cola de notificaciones es global: las pruebas no la comparten.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ modelo

#[derive(Clone, PartialEq)]
struct Producto {
    id: i64,
    /// Nombre con el que la prueba encuentra la fila.
    nombre: String,
}

type Lista = Signal<Vec<Producto>>;

fn productos(lista: &str, ids: &[i64]) -> Vec<Producto> {
    ids.iter()
        .map(|id| Producto {
            id: *id,
            nombre: format!("{lista}/{id}"),
        })
        .collect()
}

fn lista(nombre: &str, ids: &[i64]) -> Lista {
    Signal::new(productos(nombre, ids))
}

#[derive(Clone)]
struct Fila {
    cantidad: Signal<i32>,
    registro: Registration,
}

thread_local! {
    /// Filas montadas por la generación actual.
    static FILAS: RefCell<BTreeMap<String, Fila>> = const { RefCell::new(BTreeMap::new()) };
}

fn registrar(ui: &UiContext<'_>, nombre: &str) {
    let cantidad = Signal::new(0);
    let registro = restore::value(ui, "cantidad", &cantidad);
    let fila = Fila {
        cantidad: cantidad.clone(),
        registro,
    };
    FILAS.with(|filas| filas.borrow_mut().insert(nombre.to_string(), fila));
    // Como en una app real, la señal vive mientras viva su fila.
    ui.scope().on_cleanup(move || drop(cantidad));
}

/// Una fila con su estado.
#[ui::component]
fn Cantidad(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    registrar(ui, &nombre);
    ui::view!(ui => Text { key: "cantidad", text: { nombre.clone() } })
}

fn fila(nombre: &str) -> Fila {
    FILAS.with(|filas| {
        filas
            .borrow()
            .get(nombre)
            .unwrap_or_else(|| panic!("falta la fila {nombre}"))
            .clone()
    })
}

fn valor(nombre: &str) -> i32 {
    fila(nombre).cantidad.get()
}

fn poner(nombre: &str, valor: i32) {
    fila(nombre).cantidad.set(valor);
}

// -------------------------------------------------------------- generaciones

/// Una generación de la app.
struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    scope: Option<Scope>,
}

fn montar(
    snapshot: Option<Snapshot>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    FILAS.with(|filas| filas.borrow_mut().clear());
    let registry = RestorationRegistry::new(Config::new("inventario"));
    if let Some(snapshot) = snapshot {
        registry.load(snapshot).unwrap();
    }
    let scope = Rc::new(RefCell::new(None));
    let out = Rc::clone(&scope);
    let app = App::new("Inventario")
        .restoration(registry.clone())
        .root(move |ui| {
            *out.borrow_mut() = Some(ui.scope().clone());
            root(ui);
        });
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let scope = scope.take();
    Gen {
        config,
        tree,
        registry,
        scope,
    }
}

impl Gen {
    fn frame(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn capture(&self) -> Snapshot {
        self.registry.capture().expect("generación abierta")
    }

    /// Captura y destruye la app entera.
    fn finish(self) -> Snapshot {
        self.capture()
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        if let Some(scope) = &mut self.scope {
            scope.dismount(&mut self.tree);
        }
    }
}

/// Página con dos listas hermanas.
fn inventario(snapshot: Option<Snapshot>, d: &[i64], r: &[i64]) -> Gen {
    inventario_vivo(snapshot, &lista("d", d), &lista("r", r))
}

fn inventario_vivo(snapshot: Option<Snapshot>, d: &Lista, r: &Lista) -> Gen {
    let (disponibles, reservados) = (d.clone(), r.clone());
    montar(snapshot, move |ui| {
        let _ = ui::view!(ui => Column {
            key: "inventario",
            for producto in disponibles, key = producto.id {
                Cantidad { key: "fila", nombre: { producto.nombre.clone() } }
            }
            for producto in reservados, key = producto.id {
                Cantidad { key: "fila", nombre: { producto.nombre.clone() } }
            }
        });
    })
}

// ----------------------------------------------------------- caso principal

#[test]
fn c01_c05_una_fila_no_pasa_de_una_lista_a_su_hermana() {
    let _lock = lock();
    let a = inventario(None, &[125], &[]);
    poner("d/125", 37);
    let b = inventario(Some(a.finish()), &[], &[125]);
    assert_eq!(valor("r/125"), 0, "reservados recibió lo de disponibles");
    poner("r/125", 41);
    let _c = inventario(Some(b.finish()), &[125], &[]);
    assert_ne!(valor("d/125"), 41, "disponibles recibió lo de reservados");
}

#[test]
fn c01_c05_tampoco_en_sentido_inverso() {
    let _lock = lock();
    let a = inventario(None, &[], &[125]);
    poner("r/125", 37);
    let _b = inventario(Some(a.finish()), &[125], &[]);
    assert_eq!(valor("d/125"), 0);
}

#[test]
fn c02_tres_listas_rotan_sin_mezclarse() {
    let _lock = lock();
    let app = |snapshot, llena: usize| {
        let ids = |n: usize| if n == llena { &[7_i64][..] } else { &[] };
        let (a, b, c) = (lista("a", ids(0)), lista("b", ids(1)), lista("c", ids(2)));
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "tres",
                for p in a, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in b, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in c, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            });
        })
    };
    let nombres = ["a/7", "b/7", "c/7"];
    for desde in 0..3 {
        for hasta in 0..3 {
            let primera = app(None, desde);
            poner(nombres[desde], 10);
            let _segunda = app(Some(primera.finish()), hasta);
            let esperado = if desde == hasta { 10 } else { 0 };
            assert_eq!(valor(nombres[hasta]), esperado, "{desde} a {hasta}");
        }
    }
}

#[test]
fn c03_diez_listas_conservan_cada_una_lo_suyo() {
    let _lock = lock();
    let app = |snapshot, llenas: &dyn Fn(usize) -> bool| {
        let nueva = |n: usize| lista(&format!("l{n}"), if llenas(n) { &[1, 2] } else { &[] });
        let [a, b, c, d, e, f, g, h, i, j] = std::array::from_fn(nueva);
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "diez",
                for p in a, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in b, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in c, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in d, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in e, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in f, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in g, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in h, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in i, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in j, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            });
        })
    };
    let primera = app(None, &|_| true);
    for n in 0..10 {
        poner(&format!("l{n}/1"), 100 + n);
    }
    let segunda = app(Some(primera.finish()), &|_| true);
    for n in 0..10 {
        assert_eq!(valor(&format!("l{n}/1")), 100 + n);
        assert_eq!(valor(&format!("l{n}/2")), 0);
    }
    // Ahora solo las pares; después, solo las impares.
    let tercera = app(Some(segunda.finish()), &|n| n % 2 == 0);
    for n in (0..10).step_by(2) {
        poner(&format!("l{n}/2"), 200 + n);
    }
    let _cuarta = app(Some(tercera.finish()), &|n| n % 2 == 1);
    for n in (1..10).step_by(2) {
        assert_eq!(valor(&format!("l{n}/2")), 0);
    }
}

#[test]
fn c04_c06_dos_listas_vacias_y_alternancia_prolongada() {
    let _lock = lock();
    let vacia = inventario(None, &[], &[]);
    assert!(vacia.capture().is_empty());
    let mut snapshot = vacia.finish();
    for vuelta in 1..20 {
        let (d, r): (&[i64], &[i64]) = if vuelta % 2 == 0 {
            (&[125], &[])
        } else {
            (&[], &[125])
        };
        let app = inventario(Some(snapshot), d, r);
        let nombre = if vuelta % 2 == 0 { "d/125" } else { "r/125" };
        // Su último valor es el de hace dos vueltas, nunca el de la anterior.
        let esperado = if vuelta > 2 { vuelta - 2 } else { 0 };
        assert_eq!(valor(nombre), esperado, "vuelta {vuelta}");
        poner(nombre, vuelta);
        snapshot = app.finish();
    }
}

#[test]
fn c07_c08_las_mismas_claves_a_la_vez_conservan_cada_valor() {
    let _lock = lock();
    let a = inventario(None, &[1, 2], &[1, 2]);
    for (nombre, v) in [("d/1", 11), ("d/2", 12), ("r/1", 21), ("r/2", 22)] {
        poner(nombre, v);
    }
    let b = inventario(Some(a.finish()), &[1, 2], &[1, 2]);
    for (nombre, v) in [("d/1", 11), ("d/2", 12), ("r/1", 21), ("r/2", 22)] {
        assert_eq!(valor(nombre), v, "{nombre}");
    }
    assert_eq!(b.registry.stats().ambiguous, 0);
}

// ------------------------------------------------------------------ claves

fn con_texto(snapshot: Option<Snapshot>, declarada: bool, d: &[i64], r: &[i64]) -> Gen {
    // Identificador sintético con forma de UUID.
    fn uuid(id: i64) -> String {
        format!("8c1f0f7e-5d1c-4f0e-9a57-{id:012x}")
    }
    let (disponibles, reservados) = (lista("d", d), lista("r", r));
    montar(snapshot, move |ui| {
        if declarada {
            let _ = ui::view!(ui => Column {
                key: "texto",
                for p in disponibles, key = StableKey::new(uuid(p.id)) {
                    Cantidad { key: "f", nombre: { p.nombre.clone() } }
                }
                for p in reservados, key = StableKey::new(uuid(p.id)) {
                    Cantidad { key: "f", nombre: { p.nombre.clone() } }
                }
            });
        } else {
            let _ = ui::view!(ui => Column {
                key: "texto",
                for p in disponibles, key = uuid(p.id) {
                    Cantidad { key: "f", nombre: { p.nombre.clone() } }
                }
                for p in reservados, key = uuid(p.id) {
                    Cantidad { key: "f", nombre: { p.nombre.clone() } }
                }
            });
        }
    })
}

#[test]
fn c09_c10_las_claves_textuales_declaradas_tambien_quedan_aisladas() {
    let _lock = lock();
    let a = con_texto(None, true, &[125, 126], &[]);
    poner("d/125", 37);
    let b = con_texto(Some(a.finish()), true, &[126, 125], &[125]);
    assert_eq!((valor("d/125"), valor("r/125")), (37, 0));
    let _c = con_texto(Some(b.finish()), true, &[], &[125]);
    assert_eq!(valor("r/125"), 0);
}

#[test]
fn c11_una_clave_privada_sigue_fuera_de_la_captura() {
    let _lock = lock();
    let a = con_texto(None, false, &[125], &[125]);
    assert_eq!(fila("d/125").registro, Registration::Unstable);
    assert_eq!(fila("r/125").registro, Registration::Unstable);
    poner("d/125", 37);
    let snapshot = a.finish();
    assert!(snapshot.is_empty());
    let _b = con_texto(Some(snapshot), false, &[], &[125]);
    assert_eq!(valor("r/125"), 0);
}

// ---------------------------------------------------------------- anidadas

#[derive(Clone)]
struct Almacen {
    id: i64,
    disponibles: Lista,
    reservados: Lista,
}

impl PartialEq for Almacen {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

fn almacenes(snapshot: Option<Snapshot>, contenido: &[(i64, &[i64], &[i64])]) -> Gen {
    let almacenes = Signal::new(
        contenido
            .iter()
            .map(|(id, d, r)| Almacen {
                id: *id,
                disponibles: lista(&format!("{id}/d"), d),
                reservados: lista(&format!("{id}/r"), r),
            })
            .collect::<Vec<_>>(),
    );
    montar(snapshot, move |ui| {
        let _ = ui::view!(ui => Column {
            key: "almacenes",
            for almacen in almacenes, key = almacen.id {
                Existencias {
                    key: "existencias",
                    d: { almacen.disponibles.clone() },
                    r: { almacen.reservados.clone() },
                }
            }
        });
    })
}

#[ui::component]
fn Existencias(ui: &mut UiContext<'_>, d: crate::Lista, r: crate::Lista) -> WidgetId {
    ui::view!(ui => Column {
        key: "existencias",
        for p in d, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
        for p in r, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
    })
}

#[test]
fn c12_una_lista_dentro_de_otra() {
    let _lock = lock();
    let a = almacenes(None, &[(1, &[7], &[]), (2, &[], &[7])]);
    poner("1/d/7", 17);
    poner("2/r/7", 27);
    // Cada almacén cambia de lista y, además, de posición.
    let b = almacenes(Some(a.finish()), &[(2, &[7], &[]), (1, &[], &[7])]);
    assert_eq!((valor("2/d/7"), valor("1/r/7")), (0, 0));
    // De vuelta, cada valor sigue en su sitio.
    let _c = almacenes(Some(b.finish()), &[(1, &[7], &[]), (2, &[], &[7])]);
    assert_eq!((valor("1/d/7"), valor("2/r/7")), (17, 27));
}

#[derive(Clone, PartialEq)]
struct Nodo {
    id: i64,
    nombre: String,
    izquierda: Vec<Nodo>,
    derecha: Vec<Nodo>,
}

fn nodo(id: i64, nombre: &str, izquierda: Vec<Nodo>, derecha: Vec<Nodo>) -> Nodo {
    Nodo {
        id,
        nombre: nombre.into(),
        izquierda,
        derecha,
    }
}

#[ui::component]
fn Rama(
    ui: &mut UiContext<'_>,
    nombre: String,
    i: Vec<crate::Nodo>,
    d: Vec<crate::Nodo>,
) -> WidgetId {
    registrar(ui, &nombre);
    let (izquierda, derecha) = (Signal::new(i.clone()), Signal::new(d.clone()));
    ui::view!(ui => Column {
        key: "rama",
        for n in izquierda, key = n.id {
            Rama {
                key: "hija",
                nombre: { n.nombre.clone() },
                i: { n.izquierda.clone() },
                d: { n.derecha.clone() },
            }
        }
        for n in derecha, key = n.id {
            Rama {
                key: "hija",
                nombre: { n.nombre.clone() },
                i: { n.izquierda.clone() },
                d: { n.derecha.clone() },
            }
        }
    })
}

#[test]
fn c13_tres_niveles_de_listas() {
    let _lock = lock();
    let app = |snapshot, i: Vec<Nodo>, d: Vec<Nodo>| {
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "arbol",
                Rama { key: "raiz", nombre: "raiz", i: { i.clone() }, d: { d.clone() } }
            });
        })
    };
    let hoja = |nombre| vec![nodo(1, nombre, vec![], vec![])];
    let a = app(
        None,
        vec![nodo(
            1,
            "i",
            vec![nodo(1, "ii", hoja("iii"), vec![])],
            vec![],
        )],
        vec![],
    );
    for (nombre, v) in [("raiz", 1), ("i", 2), ("ii", 3), ("iii", 4)] {
        poner(nombre, v);
    }
    let snapshot = a.finish();
    let _b = app(
        Some(snapshot),
        vec![nodo(
            1,
            "i",
            vec![nodo(1, "ii", vec![], hoja("iid"))],
            vec![],
        )],
        vec![nodo(
            1,
            "d",
            vec![nodo(1, "di", hoja("dii"), vec![])],
            vec![],
        )],
    );
    for (nombre, v) in [
        ("raiz", 1),
        ("i", 2),
        ("ii", 3),
        ("iid", 0),
        ("d", 0),
        ("di", 0),
        ("dii", 0),
    ] {
        assert_eq!(valor(nombre), v, "{nombre}");
    }
}

/// `for` escrito directamente dentro del cuerpo de otro.
#[test]
fn c12_for_escrito_dentro_de_for() {
    let _lock = lock();
    let app = |snapshot, d: &[i64], r: &[i64]| {
        let almacenes = Signal::new(vec![Almacen {
            id: 1,
            disponibles: lista("d", d),
            reservados: lista("r", r),
        }]);
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "almacenes",
                for almacen in almacenes, key = almacen.id {
                    Column {
                        key: "cuerpo",
                        for p in almacen.disponibles, key = p.id {
                            Cantidad { key: "f", nombre: { p.nombre.clone() } }
                        }
                        for p in almacen.reservados, key = p.id {
                            Cantidad { key: "f", nombre: { p.nombre.clone() } }
                        }
                    }
                }
            });
        })
    };
    let a = app(None, &[7], &[]);
    poner("d/7", 5);
    let b = app(Some(a.finish()), &[], &[7]);
    assert_eq!(valor("r/7"), 0);
    let _c = app(Some(b.finish()), &[7], &[]);
    assert_eq!(valor("d/7"), 5);
}

// ------------------------------------------------- componentes y navegación

#[test]
fn c14_c28_listas_homonimas_en_componentes_hermanos() {
    let _lock = lock();
    let app = |snapshot, a: &[i64], b: &[i64]| {
        let (norte, sur) = (lista("norte", a), lista("sur", b));
        montar(snapshot, move |ui| {
            let vacia = lista("-", &[]);
            let _ = ui::view!(ui => Column {
                key: "sedes",
                Existencias { key: "norte", d: { norte.clone() }, r: { vacia.clone() } }
                Existencias { key: "sur", d: { sur.clone() }, r: { vacia.clone() } }
            });
        })
    };
    let a = app(None, &[7], &[]);
    poner("norte/7", 5);
    let b = app(Some(a.finish()), &[], &[7]);
    assert_eq!(valor("sur/7"), 0);
    let _c = app(Some(b.finish()), &[7], &[]);
    assert_eq!(valor("norte/7"), 5);
}

#[test]
fn c15_c16_el_mismo_componente_en_dos_paginas() {
    let _lock = lock();
    let app = |snapshot: Option<Snapshot>, paginas: Vec<(String, String, u64)>, swap: bool| {
        FILAS.with(|filas| filas.borrow_mut().clear());
        let nav = Navigator::new();
        let cuenta = std::cell::Cell::new(0);
        nav.route("existencias", move |ui, _| {
            let n = cuenta.replace(cuenta.get() + 1);
            // La página 0 usa una lista y la 1 la otra; `swap` las invierte.
            let (d, r): (&[i64], &[i64]) = if (n == 0) != swap {
                (&[7], &[])
            } else {
                (&[], &[7])
            };
            let (d, r) = (lista(&format!("p{n}/d"), d), lista(&format!("p{n}/r"), r));
            let _ = ui::view!(ui => Column {
                key: "pagina",
                Existencias { key: "existencias", d: { d.clone() }, r: { r.clone() } }
            });
        });
        if paginas.is_empty() {
            nav.push("existencias");
            nav.push("existencias");
        } else {
            nav.restore_pages(paginas);
        }
        let registry = RestorationRegistry::new(Config::new("inventario"));
        if let Some(snapshot) = snapshot {
            registry.load(snapshot).unwrap();
        }
        let app = App::new("Inventario")
            .navigator(nav.clone())
            .restoration(registry.clone());
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut started = Gen {
            config,
            tree,
            registry,
            scope: None,
        };
        started.frame();
        let paginas: Vec<_> = nav
            .page_instances()
            .into_iter()
            .map(|n| ("existencias".to_string(), String::new(), n))
            .collect();
        (started, paginas)
    };
    let (a, paginas) = app(None, vec![], false);
    poner("p0/d/7", 10);
    poner("p1/r/7", 21);
    let snapshot = a.capture();
    drop(a);
    let (b, _) = app(Some(snapshot), paginas.clone(), true);
    assert_eq!((valor("p0/r/7"), valor("p1/d/7")), (0, 0));
    let snapshot = b.capture();
    drop(b);
    let (_c, _) = app(Some(snapshot), paginas, false);
    assert_eq!((valor("p0/d/7"), valor("p1/r/7")), (10, 21));
}

// -------------------------------------------------------------- condicional

#[test]
fn c17_c19_una_lista_dentro_de_un_if_se_desmonta_y_vuelve() {
    let _lock = lock();
    let app = |snapshot, visible: bool, d: &[i64], r: &[i64]| {
        let (disponibles, reservados) = (lista("d", d), lista("r", r));
        let mostrar = Signal::new(visible);
        let condicion = mostrar.clone();
        let started = montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "raiz",
                if condicion {
                    Column {
                        key: "panel",
                        for p in disponibles, key = p.id {
                            Cantidad { key: "f", nombre: { p.nombre.clone() } }
                        }
                    }
                }
                for p in reservados, key = p.id {
                    Cantidad { key: "f", nombre: { p.nombre.clone() } }
                }
            });
        });
        (started, mostrar)
    };
    let (a, _m) = app(None, true, &[7], &[]);
    poner("d/7", 5);
    // Disponibles está oculta: su valor espera y no lo toma la otra lista.
    let (mut b, mostrar) = app(Some(a.finish()), false, &[7], &[7]);
    b.frame();
    assert_eq!(valor("r/7"), 0);
    mostrar.set(true);
    b.frame();
    b.frame();
    assert_eq!((valor("d/7"), valor("r/7")), (5, 0));
    // Al desmontarla y volver a montarla empieza limpia: ya se consumió.
    mostrar.set(false);
    b.frame();
    mostrar.set(true);
    b.frame();
    b.frame();
    assert_eq!((valor("d/7"), valor("r/7")), (0, 0));
}

#[test]
fn c18_dos_ramas_que_nunca_existen_juntas() {
    let _lock = lock();
    let app = |snapshot, primera: bool| {
        let (disponibles, reservados) = (lista("d", &[7]), lista("r", &[7]));
        let primera = Signal::new(primera);
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "raiz",
                if primera {
                    Column {
                        key: "rama",
                        for p in disponibles, key = p.id {
                            Cantidad { key: "f", nombre: { p.nombre.clone() } }
                        }
                    }
                } else {
                    Column {
                        key: "rama",
                        for p in reservados, key = p.id {
                            Cantidad { key: "f", nombre: { p.nombre.clone() } }
                        }
                    }
                }
            });
        })
    };
    let a = app(None, true);
    poner("d/7", 5);
    let b = app(Some(a.finish()), false);
    assert_eq!(valor("r/7"), 0);
    let _c = app(Some(b.finish()), true);
    assert_eq!(valor("d/7"), 5);
}

// ------------------------------------------------------- cambios de los datos

#[test]
fn c20_c21_c22_insertar_eliminar_y_reordenar_filas() {
    let _lock = lock();
    let (d, r) = (lista("d", &[1, 2, 3]), lista("r", &[3, 2, 1]));
    let mut a = inventario_vivo(None, &d, &r);
    for id in 1..=3 {
        poner(&format!("d/{id}"), 10 + id);
        poner(&format!("r/{id}"), 20 + id);
    }
    // En vivo: se va la 2 de disponibles, entra la 4 y cambia el orden.
    d.set(productos("d", &[4, 3, 1]));
    a.frame();
    poner("d/4", 14);
    let b = inventario(Some(a.finish()), &[1, 2, 3, 4], &[2, 3, 1, 4]);
    let leer = |l: &str| [1, 2, 3, 4].map(|id| valor(&format!("{l}/{id}")));
    assert_eq!(leer("d"), [11, 0, 13, 14]);
    assert_eq!(leer("r"), [21, 22, 23, 0]);
    drop(b);
}

// ------------------------------------------------------ cambios del programa

/// Versión del programa con el orden y las listas que se pidan.
fn version(snapshot: Option<Snapshot>, version: u8, d: &[i64], r: &[i64]) -> Gen {
    let (disponibles, reservados, nuevos) = (lista("d", d), lista("r", r), lista("n", &[7]));
    montar(snapshot, move |ui| {
        let _ = match version {
            1 => ui::view!(ui => Column {
                key: "inventario",
                for p in disponibles, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in reservados, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            }),
            // Las dos listas, en el otro orden.
            2 => ui::view!(ui => Column {
                key: "inventario",
                for p in reservados, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in disponibles, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            }),
            // Una lista nueva antes de las otras y otro estilo.
            3 => ui::view!(ui => Column {
                key: "inventario",
                gap: 12.0,
                for p in nuevos, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in disponibles, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in reservados, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            }),
            // Ya no está disponibles.
            4 => ui::view!(ui => Column {
                key: "inventario",
                for p in reservados, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            }),
            // La misma lista, con otra clave de fila.
            _ => ui::view!(ui => Column {
                key: "inventario",
                for p in disponibles, key = p.id + 1 { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for p in reservados, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
            }),
        };
    })
}

#[test]
fn c23_reordenar_las_listas_enteras() {
    let _lock = lock();
    let a = version(None, 1, &[7], &[7]);
    poner("d/7", 1);
    poner("r/7", 2);
    let _b = version(Some(a.finish()), 2, &[7], &[7]);
    assert_eq!((valor("d/7"), valor("r/7")), (1, 2));
}

#[test]
fn c24_una_lista_nueva_antes_de_otra() {
    let _lock = lock();
    let a = version(None, 1, &[7], &[]);
    poner("d/7", 1);
    let _b = version(Some(a.finish()), 3, &[7], &[7]);
    assert_eq!((valor("n/7"), valor("d/7"), valor("r/7")), (0, 1, 0));
}

#[test]
fn c25_quitar_una_lista_completa() {
    let _lock = lock();
    let a = version(None, 1, &[7], &[]);
    poner("d/7", 1);
    let _b = version(Some(a.finish()), 4, &[], &[7]);
    assert_eq!(valor("r/7"), 0);
}

#[test]
fn cambiar_la_expresion_de_la_clave_no_reasigna_filas() {
    let _lock = lock();
    let a = version(None, 1, &[7], &[]);
    poner("d/7", 1);
    // En la versión nueva, la fila del producto 6 tiene la clave 7.
    let _b = version(Some(a.finish()), 5, &[6], &[]);
    assert_eq!(valor("d/6"), 0);
}

// ------------------------------------------------------- datos compartidos

#[test]
fn c26_dos_listas_con_la_misma_senal_de_estado() {
    let _lock = lock();
    let app = |snapshot, d: &[i64], r: &[i64]| {
        let (disponibles, reservados) = (lista("d", d), lista("r", r));
        let comun = Signal::new(0);
        let (en_d, en_r) = (comun.clone(), comun.clone());
        let started = montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "comun",
                for p in disponibles, key = p.id { Comun { key: "f", valor: { en_d.clone() } } }
                for p in reservados, key = p.id { Comun { key: "f", valor: { en_r.clone() } } }
            });
        });
        (started, comun)
    };
    let (a, comun) = app(None, &[7], &[7]);
    comun.set(9);
    // La señal es deliberadamente común: la recupera desde cualquiera.
    let (_b, comun) = app(Some(a.finish()), &[7], &[7]);
    assert_eq!(comun.get(), 9);
}

#[ui::component]
fn Comun(ui: &mut UiContext<'_>, valor: engine::state::Signal<i32>) -> WidgetId {
    restore::value(ui, "comun", &valor);
    ui::view!(ui => Text { key: "t", text: "fila" })
}

/// Fila sin nombre propio: la prueba la encuentra por orden de montaje.
#[ui::component]
fn Contada(ui: &mut UiContext<'_>, grupo: String) -> WidgetId {
    let n = (0..)
        .find(|n| FILAS.with(|filas| !filas.borrow().contains_key(&format!("{grupo}/{n}"))))
        .unwrap();
    registrar(ui, &format!("{grupo}/{n}"));
    ui::view!(ui => Text { key: "t", text: "fila" })
}

#[test]
fn c27_c29_la_misma_coleccion_en_dos_listas() {
    let _lock = lock();
    // Cada lista tiene su estado: mismas claves, misma señal y mismo aspecto.
    let app = |snapshot| {
        let todos = lista("t", &[7]);
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "raiz",
                for p in todos, key = p.id {
                    Contada { key: "f", grupo: "resumen" }
                }
                Column {
                    key: "detalle",
                    for p in todos, key = p.id {
                        Contada { key: "f", grupo: "detalle" }
                    }
                }
            });
        })
    };
    let a = app(None);
    poner("resumen/0", 1);
    poner("detalle/0", 2);
    let _b = app(Some(a.finish()));
    assert_eq!((valor("resumen/0"), valor("detalle/0")), (1, 2));
}

#[test]
fn dos_listas_indistinguibles_no_transfieren_nada() {
    let _lock = lock();
    let app = |snapshot| {
        let todos = lista("t", &[7]);
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "raiz",
                for p in todos, key = p.id { Contada { key: "f", grupo: "igual" } }
                for p in todos, key = p.id { Contada { key: "f", grupo: "igual" } }
            });
        })
    };
    let a = app(None);
    poner("igual/0", 1);
    poner("igual/1", 2);
    let snapshot = a.finish();
    assert!(snapshot.is_empty());
    let _b = app(Some(snapshot));
    assert_eq!((valor("igual/0"), valor("igual/1")), (0, 0));
}

#[derive(Clone, PartialEq)]
struct Aviso {
    codigo: u8,
    nombre: String,
}

#[ui::component]
fn TextoAviso(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    registrar(ui, &nombre);
    ui::view!(ui => Text { key: "t", text: "aviso" })
}

#[test]
fn c30_dos_listas_con_tipos_de_fila_distintos() {
    let _lock = lock();
    let app = |snapshot, d: &[i64], a: &[u8]| {
        let disponibles = lista("d", d);
        let avisos = Signal::new(
            a.iter()
                .map(|codigo| Aviso {
                    codigo: *codigo,
                    nombre: format!("aviso/{codigo}"),
                })
                .collect::<Vec<_>>(),
        );
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "raiz",
                for p in disponibles, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
                for a in avisos, key = a.codigo { TextoAviso { key: "f", nombre: { a.nombre.clone() } } }
            });
        })
    };
    let a = app(None, &[7], &[]);
    poner("d/7", 1);
    let b = app(Some(a.finish()), &[], &[7]);
    assert_eq!(valor("aviso/7"), 0);
    let _c = app(Some(b.finish()), &[7], &[7]);
    assert_eq!((valor("d/7"), valor("aviso/7")), (1, 0));
}

// ------------------------------------------- la misma `view!` varias veces

/// Función corriente, sin `#[component]`: las dos llamadas comparten scope.
fn tabla(ui: &mut UiContext<'_>, productos: &Lista) {
    let productos = productos.clone();
    let _ = ui::view!(ui => Column {
        key: "tabla",
        for p in productos, key = p.id { Cantidad { key: "f", nombre: { p.nombre.clone() } } }
    });
}

#[test]
fn una_funcion_llamada_dos_veces_no_mezcla_sus_listas() {
    let _lock = lock();
    let app = |snapshot, d: &[i64], r: &[i64]| {
        let (disponibles, reservados) = (lista("d", d), lista("r", r));
        montar(snapshot, move |ui| {
            tabla(ui, &disponibles);
            tabla(ui, &reservados);
        })
    };
    let a = app(None, &[7], &[]);
    poner("d/7", 5);
    let snapshot = a.finish();
    let _b = app(Some(snapshot), &[], &[7]);
    assert_eq!(valor("r/7"), 0);
}

#[test]
fn la_misma_funcion_con_una_clave_por_llamada_conserva_cada_lista() {
    let _lock = lock();
    let app = |snapshot, d: &[i64], r: &[i64]| {
        let (disponibles, reservados) = (lista("d", d), lista("r", r));
        montar(snapshot, move |ui| {
            ui.with_key("disponibles", |ui| tabla(ui, &disponibles))
                .unwrap();
            ui.with_key("reservados", |ui| tabla(ui, &reservados))
                .unwrap();
        })
    };
    let a = app(None, &[7], &[]);
    poner("d/7", 5);
    let b = app(Some(a.finish()), &[], &[7]);
    assert_eq!(valor("r/7"), 0);
    let _c = app(Some(b.finish()), &[7], &[7]);
    assert_eq!((valor("d/7"), valor("r/7")), (5, 0));
}

// ------------------------------------------------------- `KeyedList` a mano

/// Cada `KeyedList` es dueña de los hijos de su contenedor.
fn contenedor(ui: &mut UiContext<'_>) -> WidgetId {
    let padre = ui.parent();
    let id = (ui.tree_mut()).create_widget(Some(padre), Style::default(), Paint::None);
    ui.scope().own_in(ui.tree(), id).unwrap();
    id
}

/// Lista construida con la API imperativa.
fn manual(ui: &mut UiContext<'_>, nombre: &'static str, ids: &[i64]) {
    let mut lista: KeyedList<i64, ()> = KeyedList::new(ui.scope());
    let contenedor = contenedor(ui);
    lista.set_items(
        ui.tree_mut(),
        contenedor,
        ids,
        |id| *id,
        |tree, scope, parent, id, _| {
            let mut ui = UiContext::new(tree, scope, parent.unwrap()).unwrap();
            registrar(&ui, &format!("{nombre}/{id}"));
            let _ = ui.text("fila").mount();
        },
        |_, _, _| {},
    );
}

fn manuales(snapshot: Option<Snapshot>, con_clave: bool, d: Vec<i64>, r: Vec<i64>) -> Gen {
    montar(snapshot, move |ui| {
        if con_clave {
            ui.with_key("disponibles", |ui| manual(ui, "d", &d))
                .unwrap();
            ui.with_key("reservados", |ui| manual(ui, "r", &r)).unwrap();
        } else {
            manual(ui, "d", &d);
            manual(ui, "r", &r);
        }
    })
}

#[test]
fn una_lista_imperativa_sin_clave_no_transfiere_nada() {
    let _lock = lock();
    let a = manuales(None, false, vec![7], vec![]);
    poner("d/7", 5);
    let snapshot = a.finish();
    let _b = manuales(Some(snapshot), false, vec![], vec![7]);
    assert_eq!(valor("r/7"), 0);
}

#[test]
fn una_lista_imperativa_con_clave_conserva_lo_suyo() {
    let _lock = lock();
    let a = manuales(None, true, vec![7], vec![]);
    poner("d/7", 5);
    let b = manuales(Some(a.finish()), true, vec![], vec![7]);
    assert_eq!(valor("r/7"), 0);
    let _c = manuales(Some(b.finish()), true, vec![7], vec![7]);
    assert_eq!((valor("d/7"), valor("r/7")), (5, 0));
}

#[test]
fn dos_listas_imperativas_bajo_la_misma_clave_no_transfieren_nada() {
    let _lock = lock();
    let app = |snapshot, d: Vec<i64>, r: Vec<i64>| {
        montar(snapshot, move |ui| {
            ui.with_key("productos", |ui| {
                manual(ui, "d", &d);
                manual(ui, "r", &r);
            })
            .unwrap();
        })
    };
    let a = app(None, vec![7], vec![]);
    poner("d/7", 5);
    let _b = app(Some(a.finish()), vec![], vec![7]);
    assert_eq!(valor("r/7"), 0);
}

/// `with_key` dentro de la fila no dice de qué lista es.
#[test]
fn nombrar_la_fila_no_identifica_la_lista_imperativa() {
    let _lock = lock();
    let app = montar(None, |ui| {
        let contenedor = contenedor(ui);
        let mut lista: KeyedList<i64, ()> = KeyedList::new(ui.scope());
        lista.set_items(
            ui.tree_mut(),
            contenedor,
            &[7],
            |id| *id,
            |tree, scope, parent, id, _| {
                let mut ui = UiContext::new(tree, scope, parent.unwrap()).unwrap();
                ui.with_key("campo", |ui| registrar(ui, &format!("m/{id}")))
                    .unwrap();
            },
            |_, _, _| {},
        );
    });
    assert_eq!(fila("m/7").registro, Registration::Unstable);
    assert!(app.capture().is_empty());
}

// ------------------------------------------------------- repetidas en vivo

/// Una tabla, y cómo montar otra igual más tarde en el mismo scope.
fn con_segunda(snapshot: Option<Snapshot>) -> Gen {
    let (disponibles, reservados) = (lista("d", &[7]), lista("r", &[]));
    montar(snapshot, move |ui| {
        tabla(ui, &disponibles);
        let (scope, padre) = (ui.scope().clone(), ui.parent());
        SEGUNDA.with(|segunda| {
            *segunda.borrow_mut() = Some(Box::new(move |tree: &mut WidgetTree| {
                let hija = scope.child();
                let mut ui = UiContext::new(tree, &hija, padre).unwrap();
                tabla(&mut ui, &reservados);
                hija
            }));
        });
    })
}

type Montar = Box<dyn FnOnce(&mut WidgetTree) -> Scope>;

thread_local! {
    static SEGUNDA: RefCell<Option<Montar>> = const { RefCell::new(None) };
}

#[test]
fn una_lista_repetida_queda_fuera_aunque_la_otra_se_cierre() {
    let _lock = lock();
    let mut a = con_segunda(None);
    poner("d/7", 5);
    assert_eq!(a.capture().len(), 1);
    let segunda = SEGUNDA.with(|s| s.borrow_mut().take()).unwrap();
    let mut scope = segunda(&mut a.tree);
    // La otra está vacía, pero ya no se sabe de quién es la fila 7.
    assert!(a.capture().is_empty());
    scope.dismount(&mut a.tree);
    a.frame();
    assert!(a.capture().is_empty());
    assert_eq!(a.registry.stats().ambiguous, 1);
    // La app no pierde nada: solo deja de participar.
    assert_eq!(valor("d/7"), 5);
}

#[test]
fn una_coincidencia_pasajera_no_descarta_nada() {
    let _lock = lock();
    let mut a = con_segunda(None);
    poner("d/7", 5);
    let segunda = SEGUNDA.with(|s| s.borrow_mut().take()).unwrap();
    let mut scope = segunda(&mut a.tree);
    // Como una reconstrucción: la otra se suelta antes del siguiente frame.
    scope.dismount(&mut a.tree);
    a.frame();
    assert_eq!(a.capture().len(), 1);
}

// --------------------------------------------------------- datos sensibles

const SECRETO: &str = "QA_SECRET_013C1_ÑÁ🔑";

#[derive(Clone)]
struct Protegida {
    clave: Signal<String>,
    nota: Signal<String>,
}

thread_local! {
    static PROTEGIDAS: RefCell<BTreeMap<String, Protegida>> = const { RefCell::new(BTreeMap::new()) };
    /// Dice si `nota` es sensible en esta versión de la app.
    static NOTA_SENSIBLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `clave` la protege el editor; `nota` puede pasar de normal a sensible.
#[ui::component]
fn Credencial(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let (clave, nota) = (Signal::new(String::new()), Signal::new(String::new()));
    if NOTA_SENSIBLE.with(std::cell::Cell::get) {
        // Una copia marca la señal compartida.
        nota.clone().mark_sensitive();
    }
    restore::value(ui, "clave", &clave);
    restore::value(ui, "nota", &nota);
    let fila = Protegida {
        clave: clave.clone(),
        nota,
    };
    PROTEGIDAS.with(|filas| filas.borrow_mut().insert(nombre, fila));
    ui::view!(ui => TextField { key: "clave", secure: true, text: bind(clave) })
}

#[test]
fn las_filas_sensibles_no_salen_de_ninguna_lista() {
    let _lock = lock();
    let app = |snapshot, sensible: bool, d: &[i64], r: &[i64]| {
        NOTA_SENSIBLE.with(|nota| nota.set(sensible));
        let (disponibles, reservados) = (lista("d", d), lista("r", r));
        montar(snapshot, move |ui| {
            let _ = ui::view!(ui => Column {
                key: "credenciales",
                for p in disponibles, key = p.id { Credencial { key: "f", nombre: { p.nombre.clone() } } }
                for p in reservados, key = p.id { Credencial { key: "f", nombre: { p.nombre.clone() } } }
            });
        })
    };
    let leer = |nombre: &str| {
        let fila = PROTEGIDAS.with(|filas| filas.borrow()[nombre].clone());
        (fila.clave.get(), fila.nota.get())
    };
    let a = app(None, false, &[7], &[7]);
    for nombre in ["d/7", "r/7"] {
        let fila = PROTEGIDAS.with(|filas| filas.borrow()[nombre].clone());
        fila.clave.set(SECRETO.into());
        fila.nota.set(format!("nota {nombre}"));
    }
    let snapshot = a.capture();
    assert_eq!(snapshot.len(), 2, "solo las dos notas");
    let diagnostico = format!("{snapshot:?} {:?}", a.registry);
    for privado in [SECRETO, "nota d/7", "credenciales", "disponibles"] {
        assert!(!diagnostico.contains(privado), "{privado}");
    }
    let b = app(Some(a.finish()), false, &[7], &[]);
    assert_eq!(leer("d/7"), (String::new(), "nota d/7".into()));
    // La nota pasó a ser sensible: no se captura ni recibe lo pendiente.
    let c = app(Some(b.finish()), true, &[7], &[7]);
    assert_eq!(leer("d/7"), (String::new(), String::new()));
    assert_eq!(leer("r/7"), (String::new(), String::new()));
    assert!(c.finish().is_empty());
}

// ------------------------------------------------------------- generaciones

#[test]
fn cambiar_el_tipo_entero_de_la_clave_no_pierde_la_fila() {
    let _lock = lock();
    let app = |snapshot, ancha: bool| {
        let disponibles = lista("d", &[7]);
        let angostas = Signal::new(vec![7_u32]);
        montar(snapshot, move |ui| {
            let nombre = Some("misma");
            if ancha {
                ui::__view::mount_view_list(
                    ui,
                    nombre,
                    &disponibles,
                    |p| p.id,
                    |ui, p| {
                        registrar(ui, &p.nombre);
                        ui.text("-").mount().id()
                    },
                );
            } else {
                ui::__view::mount_view_list(
                    ui,
                    nombre,
                    &angostas,
                    |id| *id,
                    |ui, id| {
                        registrar(ui, &format!("d/{id}"));
                        ui.text("-").mount().id()
                    },
                );
            }
        })
    };
    let a = app(None, false);
    poner("d/7", 5);
    let _b = app(Some(a.finish()), true);
    assert_eq!(valor("d/7"), 5);
}

/// Cien generaciones comparadas con un modelo que no conoce el registro.
#[test]
fn cien_generaciones_coinciden_con_el_modelo() {
    let _lock = lock();
    let mut azar = 0x9E37_79B9_u32;
    let mut sortear = move |tope: u32| {
        azar ^= azar << 13;
        azar ^= azar >> 17;
        azar ^= azar << 5;
        azar % tope
    };
    // Valor guardado y capturas que lleva sin destino.
    let mut modelo = BTreeMap::<String, (i32, u8)>::new();
    let mut snapshot = None;
    for generacion in 1..=100 {
        let mut elegir = || -> Vec<i64> {
            let mut ids: Vec<i64> = (1..=5).filter(|_| sortear(2) == 0).collect();
            let giro = sortear(5) as usize % ids.len().max(1);
            ids.rotate_left(giro);
            ids
        };
        let (d, r) = (elegir(), elegir());
        let app = inventario(snapshot.take(), &d, &r);
        let mut vivas = Vec::new();
        for (lista, ids) in [("d", &d), ("r", &r)] {
            vivas.extend(ids.iter().map(|id| format!("{lista}/{id}")));
        }
        for (n, nombre) in vivas.iter().enumerate() {
            let esperado = modelo.get(nombre).map_or(0, |(valor, _)| *valor);
            assert_eq!(valor(nombre), esperado, "{nombre} en {generacion}");
            if n % 2 == 0 {
                poner(nombre, generacion * 100 + n as i32);
            }
            modelo.insert(nombre.clone(), (valor(nombre), 0));
        }
        modelo.retain(|nombre, (_, esperas)| {
            *esperas += u8::from(!vivas.contains(nombre));
            *esperas <= restore::MAX_CARRIES
        });
        let captura = app.finish();
        assert_eq!(captura.len(), modelo.len());
        snapshot = Some(captura);
    }
}
