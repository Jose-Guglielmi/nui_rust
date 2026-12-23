//! 013-H: restauración del scroll entre generaciones y procesos, con `App`,
//! `view!`, `Navigator`, layout y post-layout reales.
//!
//! Las pruebas `r*` se escribieron contra el motor anterior a 013-H y solo usan
//! API que ya existía: el scroll se mueve con `set_scroll_offset` y se observa
//! con `scroll_offset` y el layout. Documentan qué se perdía antes.
//!
//! Todos los datos son sintéticos.

#![allow(missing_docs)]

use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::prelude::{length, percent};
use engine::taffy::{Size, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::UiContext;
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Hold, RestorationRegistry, ScrollPhase, ScrollRestore, Snapshot};
use ui::scope::Scope;
use ui::virtual_list::{VirtualList, VirtualListOptions, VirtualViewport};

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ modelo

#[derive(Clone, PartialEq)]
struct Prod {
    id: i64,
    alto: f32,
}

thread_local! {
    /// Raíz devuelta por `view!` de cada vista montada, por nombre.
    static RAICES: RefCell<Vec<(String, WidgetId)>> = RefCell::default();
    static LISTAS: RefCell<Vec<(String, Signal<Vec<Prod>>)>> = RefCell::default();
    static MANEJOS: RefCell<Vec<(String, ScrollRestore)>> = RefCell::default();
    static ESPERAS: RefCell<Vec<(String, Hold)>> = RefCell::default();
}

fn manejar(nombre: &str, handle: ScrollRestore) {
    MANEJOS.with(|m| m.borrow_mut().push((nombre.into(), handle)));
}

fn manejo(nombre: &str) -> ScrollRestore {
    MANEJOS.with(|m| {
        m.borrow()
            .iter()
            .rev()
            .find(|(n, _)| n == nombre)
            .map(|(_, h)| h.clone())
            .unwrap_or_else(|| panic!("sin manejo {nombre}"))
    })
}

fn esperar(nombre: &str, hold: Hold) {
    ESPERAS.with(|e| e.borrow_mut().push((nombre.into(), hold)));
}

/// Suelta el `Hold` de `nombre`; con `descartar`, lo descarta.
fn soltar(nombre: &str, descartar: bool) {
    let hold = ESPERAS.with(|e| {
        let mut esperas = e.borrow_mut();
        let at = esperas
            .iter()
            .position(|(n, _)| n == nombre)
            .expect("sin espera");
        esperas.remove(at).1
    });
    if descartar {
        hold.discard();
    } else {
        drop(hold);
    }
}

fn anotar(nombre: &str, id: WidgetId) {
    RAICES.with(|r| r.borrow_mut().push((nombre.into(), id)));
}

fn raiz(nombre: &str) -> WidgetId {
    RAICES.with(|r| {
        r.borrow()
            .iter()
            .rev()
            .find(|(n, _)| n == nombre)
            .map(|(_, id)| *id)
            .unwrap_or_else(|| panic!("no se montó {nombre}"))
    })
}

fn productos(ids: impl IntoIterator<Item = i64>, alto: impl Fn(i64) -> f32) -> Vec<Prod> {
    ids.into_iter()
        .map(|id| Prod { id, alto: alto(id) })
        .collect()
}

fn fijo(_: i64) -> f32 {
    50.0
}

/// Alturas distintas y deterministas: 40, 55, 70 o 85.
fn variable(id: i64) -> f32 {
    40.0 + 15.0 * (id.rem_euclid(4)) as f32
}

fn senal(nombre: &str, inicial: Vec<Prod>) -> Signal<Vec<Prod>> {
    let s = Signal::new(inicial);
    LISTAS.with(|l| l.borrow_mut().push((nombre.into(), s.clone())));
    s
}

fn lista(nombre: &str) -> Signal<Vec<Prod>> {
    LISTAS.with(|l| {
        l.borrow()
            .iter()
            .rev()
            .find(|(n, _)| n == nombre)
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| panic!("sin lista {nombre}"))
    })
}

fn olvidar() {
    RAICES.with(|r| r.borrow_mut().clear());
    LISTAS.with(|l| l.borrow_mut().clear());
    MANEJOS.with(|m| m.borrow_mut().clear());
    ESPERAS.with(|e| e.borrow_mut().clear());
}

// --------------------------------------------------------------- generación

const VIEWPORT: [f32; 2] = [400.0, 600.0];

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    viewport: [f32; 2],
}

impl Gen {
    /// Un frame del motor: `on_frame`, cambios pendientes, layout si hace
    /// falta y la fase post-layout, en el mismo orden que `render_frame`.
    fn frame(&mut self) {
        let _ = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        let size = Size {
            width: self.viewport[0],
            height: self.viewport[1],
        };
        if self.tree.needs_layout(size)
            && let Some(root) = self.tree.root()
            && self.tree.compute_layout(root, size)
        {
            let _ = self.tree.run_post_layout_hooks();
            if let Some(hook) = self.config.on_post_layout.as_mut() {
                hook(&mut self.tree, self.viewport);
            }
        }
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    fn offset(&self, scroll: WidgetId) -> [f32; 2] {
        self.tree.scroll_offset(scroll)
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

enum Carga {
    Memoria(Snapshot),
    Bytes(Vec<u8>),
}

#[derive(Clone, Copy, Debug)]
enum Modo {
    Memoria,
    Bytes,
}

const MODOS: [Modo; 2] = [Modo::Memoria, Modo::Bytes];

fn config() -> Config {
    Config::new("qa013h").owner("cuenta-1")
}

fn arrancar(
    carga: Option<Carga>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    arrancar_con(config(), carga, nav, root)
}

fn arrancar_con(
    config: Config,
    carga: Option<Carga>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let registry = RestorationRegistry::new(config);
    match carga {
        Some(Carga::Memoria(snapshot)) => registry.load(snapshot).unwrap(),
        Some(Carga::Bytes(bytes)) => registry.load_bytes(&bytes).unwrap(),
        None => {}
    }
    iniciar(registry, nav, root)
}

fn iniciar(
    registry: RestorationRegistry,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    olvidar();
    let app = App::new("QA").restoration(registry.clone());
    let app = match nav {
        Some(nav) => app.navigator(nav),
        None => app.root(root),
    };
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut started = Gen {
        config,
        tree,
        registry,
        viewport: VIEWPORT,
    };
    started.frames(3);
    started
}

fn guardar(g: Gen, modo: Modo) -> Carga {
    let carga = match modo {
        Modo::Memoria => Carga::Memoria(g.registry.capture().unwrap()),
        Modo::Bytes => Carga::Bytes(g.registry.save_bytes().unwrap()),
    };
    drop(g);
    carga
}

// ------------------------------------------------------------------ vistas

/// Fila de alto fijo. Se construye a mano: una expresión de `height` dentro
/// del cuerpo de un `for` de `view!` no llega al estilo (ver REGRESIONES).
#[ui::component]
fn Fila(ui: &mut UiContext<'_>, alto: f32) -> WidgetId {
    ui.row().height(alto).fill_width().shrink(0.0).mount().id()
}

/// Lista vertical de productos dentro de un `Scroll` de 400 × 600.
fn inventario(inicial: Vec<Prod>) -> impl for<'a> FnOnce(&mut UiContext<'a>) + 'static {
    move |ui: &mut UiContext<'_>| {
        let productos = senal("productos", inicial);
        let id = ui::view!(ui => Scroll {
            key: "productos",
            direction: "vertical",
            width: 400,
            height: 600,
            Column {
                key: "filas",
                width: "100%",
                for p in productos, key = p.id {
                    Fila { key: "fila", alto: { p.alto } }
                }
            }
        });
        anotar("productos", id);
    }
}

/// Formulario estático alto, sin filas.
fn formulario(ui: &mut UiContext<'_>) {
    let id = ui::view!(ui => Scroll {
        key: "formulario",
        direction: "vertical",
        width: 400,
        height: 600,
        Column {
            key: "campos",
            width: "100%",
            Row { key: "a", height: 900, Text { key: "ta", text: "·" } }
            Row { key: "b", height: 900, Text { key: "tb", text: "·" } }
        }
    });
    anotar("formulario", id);
}

// ------------------------------------------------------------ mediciones

/// Contenedor de las filas del `for` del inventario.
fn filas(g: &Gen) -> WidgetId {
    let scroll = raiz("productos");
    let column = g.tree.children(scroll)[0];
    g.tree.children(column)[0]
}

/// Posición de `widget` en el contenido de `scroll`.
fn en_contenido(g: &Gen, widget: WidgetId, scroll: WidgetId) -> Option<f32> {
    let mut y = 0.0;
    let mut current = widget;
    while current != scroll {
        y += g.tree.layout(current)?.location.y;
        current = g.tree.parent(current)?;
    }
    Some(y)
}

/// Posición de la fila `id` respecto del borde superior del viewport.
fn en_pantalla(g: &Gen, id: i64) -> Option<f32> {
    let lista = lista("productos").get();
    let index = lista.iter().position(|p| p.id == id)?;
    let fila = *g.tree.children(filas(g)).get(index)?;
    let scroll = raiz("productos");
    Some(en_contenido(g, fila, scroll)? - g.offset(scroll)[1])
}

/// Primera fila visible y su posición respecto del viewport.
fn primera_visible(g: &Gen) -> Option<(i64, f32)> {
    let lista = lista("productos").get();
    lista
        .iter()
        .map(|p| (p.id, en_pantalla(g, p.id).unwrap()))
        .find(|(id, y)| y + lista.iter().find(|p| p.id == *id).unwrap().alto > 0.0)
}

fn cerca(a: f32, b: f32) -> bool {
    (a - b).abs() <= TOLERANCIA
}

/// Tolerancia de comparación en px lógicos: el layout redondea a píxel y el
/// motor acota con 0,5 px (ver `HEIGHT_EPSILON` y el clamp de scroll).
const TOLERANCIA: f32 = 0.5;

// ======================================================== reproducciones

/// R01. Formulario estático: el desplazamiento vertical debe volver.
#[test]
fn r01_formulario_conserva_la_posicion() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, formulario);
        let scroll = raiz("formulario");
        let _ = a.tree.set_scroll_offset(scroll, [0.0, 735.0]);
        a.frames(2);
        assert!(cerca(a.offset(scroll)[1], 735.0));
        let mut b = arrancar(Some(guardar(a, modo)), None, formulario);
        b.frames(2);
        let scroll = raiz("formulario");
        assert!(
            cerca(b.offset(scroll)[1], 735.0),
            "{modo:?}: offset {:?}",
            b.offset(scroll)
        );
    }
}

/// R02. Misma lista: el mismo producto, en el mismo píxel.
#[test]
fn r02_misma_lista_mismo_producto() {
    let _l = lock();
    let datos = || productos(1..=1000, variable);
    for modo in MODOS {
        let mut a = arrancar(None, None, inventario(datos()));
        let scroll = raiz("productos");
        let destino = en_pantalla(&a, 154).unwrap() - 23.0;
        let _ = a.tree.set_scroll_offset(scroll, [0.0, destino]);
        a.frames(2);
        assert!(cerca(en_pantalla(&a, 154).unwrap(), 23.0));
        let mut b = arrancar(Some(guardar(a, modo)), None, inventario(datos()));
        b.frames(2);
        let y = en_pantalla(&b, 154).unwrap();
        assert!(cerca(y, 23.0), "{modo:?}: 154 en {y}");
    }
}

/// R03. 20 productos nuevos arriba: el mismo producto sigue a la vista.
#[test]
fn r03_veinte_nuevos_arriba() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, inventario(productos(1..=1000, variable)));
        let scroll = raiz("productos");
        let destino = en_pantalla(&a, 154).unwrap() + 17.0;
        let _ = a.tree.set_scroll_offset(scroll, [0.0, destino]);
        a.frames(2);
        let nuevos = productos((2001..=2020).chain(1..=1000), variable);
        let mut b = arrancar(Some(guardar(a, modo)), None, inventario(nuevos));
        b.frames(2);
        let y = en_pantalla(&b, 154).unwrap();
        assert!(cerca(y, -17.0), "{modo:?}: 154 en {y}");
    }
}

/// R04. La lista llega más tarde: la posición espera a los datos.
#[test]
fn r04_datos_tardios() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, inventario(productos(1..=1000, fijo)));
        let scroll = raiz("productos");
        let _ = a.tree.set_scroll_offset(scroll, [0.0, 154.0 * 50.0 - 10.0]);
        a.frames(2);
        let mut b = arrancar(Some(guardar(a, modo)), None, inventario(Vec::new()));
        b.frames(3);
        lista("productos").set(productos(1..=1000, fijo));
        b.frames(3);
        let y = en_pantalla(&b, 155).unwrap();
        assert!(cerca(y, 10.0), "{modo:?}: 155 en {y}");
    }
}

/// R05. Primera fila visible tras volver con la misma lista.
#[test]
fn r05_primera_visible() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(productos(1..=300, fijo)));
    let _ = a.tree.set_scroll_offset(raiz("productos"), [0.0, 2025.0]);
    a.frames(2);
    let antes = primera_visible(&a).unwrap();
    let mut b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        inventario(productos(1..=300, fijo)),
    );
    b.frames(2);
    assert_eq!(primera_visible(&b).map(|(id, _)| id), Some(antes.0));
}

// ======================================================== 013-H: arnés

#[derive(Clone, Copy, Default)]
struct Opc {
    /// Retiene la restauración con `restore::hold` hasta `soltar`.
    espera: bool,
    /// `restore: false` en `view!` y `restore::scroll_anchor` a mano.
    manual: bool,
    /// Igual, pero por posición: `restore::scroll`.
    posicion: bool,
    /// El scroll ocupa toda la ventana en vez de 400 × 600.
    pantalla: bool,
}

fn inventario_opc(
    inicial: Vec<Prod>,
    opc: Opc,
) -> impl for<'a> FnOnce(&mut UiContext<'a>) + 'static {
    move |ui: &mut UiContext<'_>| montar_inventario(ui, inicial, opc)
}

fn montar_inventario(ui: &mut UiContext<'_>, inicial: Vec<Prod>, opc: Opc) {
    if opc.espera {
        esperar("productos", restore::hold(ui));
    }
    let productos = senal("productos", inicial);
    let a_mano = opc.manual || opc.posicion;
    let id = match (a_mano, opc.pantalla) {
        (false, false) => ui::view!(ui => Scroll {
            key: "productos", direction: "vertical", width: 400, height: 600,
            Column { key: "filas", width: "100%",
                for p in productos, key = p.id { Fila { key: "fila", alto: { p.alto } } }
            }
        }),
        (false, true) => ui::view!(ui => Scroll {
            key: "productos", direction: "vertical", width: "100%", height: "100%",
            Column { key: "filas", width: "100%",
                for p in productos, key = p.id { Fila { key: "fila", alto: { p.alto } } }
            }
        }),
        (true, _) => ui::view!(ui => Scroll {
            key: "productos", direction: "vertical", restore: false, width: 400, height: 600,
            Column { key: "filas", width: "100%",
                for p in productos, key = p.id { Fila { key: "fila", alto: { p.alto } } }
            }
        }),
    };
    if opc.posicion {
        manejar("productos", restore::scroll(ui, "productos", id));
    } else if opc.manual {
        manejar("productos", restore::scroll_anchor(ui, "productos", id));
    }
    anotar("productos", id);
}

/// Lienzo de `contenido` px dentro de un scroll en los dos ejes de `vista` px.
fn lienzo(
    contenido: [f32; 2],
    vista: [f32; 2],
) -> impl for<'a> FnOnce(&mut UiContext<'a>) + 'static {
    move |ui: &mut UiContext<'_>| {
        let handle = ui
            .column()
            .scroll_policy(ui::ScrollPolicy::BOTH)
            .width(vista[0])
            .height(vista[1])
            .children(|ui| {
                let _ = ui
                    .column()
                    .width(contenido[0])
                    .height(contenido[1])
                    .shrink(0.0)
                    .mount();
            });
        let id = handle.id();
        manejar("lienzo", restore::scroll(ui, "lienzo", id));
        anotar("lienzo", id);
    }
}

fn mover(g: &mut Gen, nombre: &str, offset: [f32; 2]) {
    let _ = g.tree.set_scroll_offset(raiz(nombre), offset);
    g.frames(2);
}

/// Deja la fila `id` a `y` px del borde superior del viewport.
fn ver(g: &mut Gen, id: i64, y: f32) {
    let scroll = raiz("productos");
    let actual = g.offset(scroll)[1];
    let destino = en_pantalla(g, id).unwrap() + actual - y;
    mover(g, "productos", [0.0, destino]);
    assert!(
        cerca(en_pantalla(g, id).unwrap(), y),
        "preparar {id} en {y}"
    );
}

fn fila_en(g: &Gen, id: i64) -> f32 {
    en_pantalla(g, id).unwrap_or_else(|| panic!("{id} no está montado"))
}

fn fase(nombre: &str) -> ScrollPhase {
    manejo(nombre).phase()
}

fn mil(alto: fn(i64) -> f32) -> Vec<Prod> {
    productos(1..=1000, alto)
}

/// La 154 asoma 12 px recortada por arriba: es la primera fila visible.
const Y154: f32 = -12.0;

/// Generación A con el inventario, la fila 154 a [`Y154`] y guardada.
fn guardado_154(modo: Modo, alto: fn(i64) -> f32) -> Carga {
    let mut a = arrancar(None, None, inventario(mil(alto)));
    ver(&mut a, 154, Y154);
    guardar(a, modo)
}

/// Valores de la captura: en estas pruebas solo hay scrolls.
fn cuantos_scrolls(bytes: &[u8]) -> usize {
    Snapshot::decode(bytes, &restore::Limits::default())
        .unwrap()
        .len()
}

// ============================================ A: scroll por posición

#[test]
fn p01_bidimensional_vuelve_en_los_dos_ejes() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, lienzo([2000.0, 3000.0], [400.0, 600.0]));
        mover(&mut a, "lienzo", [333.0, 777.0]);
        let mut b = arrancar(
            Some(guardar(a, modo)),
            None,
            lienzo([2000.0, 3000.0], [400.0, 600.0]),
        );
        assert_eq!(b.offset(raiz("lienzo")), [333.0, 777.0], "{modo:?}");
        assert_eq!(fase("lienzo"), ScrollPhase::Applied);
        b.frames(3);
        assert_eq!(b.offset(raiz("lienzo")), [333.0, 777.0]);
    }
}

#[test]
fn p02_contenido_mas_corto_se_ajusta_y_espera() {
    let _l = lock();
    let mut a = arrancar(None, None, lienzo([400.0, 3000.0], [400.0, 600.0]));
    mover(&mut a, "lienzo", [0.0, 2300.0]);
    let b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        lienzo([400.0, 2000.0], [400.0, 600.0]),
    );
    assert_eq!(b.offset(raiz("lienzo")), [0.0, 1400.0]);
    assert_eq!(fase("lienzo"), ScrollPhase::WaitingContent);
}

#[test]
fn p03_otro_viewport_conserva_la_proporcion() {
    let _l = lock();
    let mut a = arrancar(None, None, lienzo([1400.0, 3000.0], [400.0, 600.0]));
    mover(&mut a, "lienzo", [500.0, 1200.0]);
    // Rotación: el viewport pasa a 600 × 400.
    let b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        lienzo([1400.0, 3000.0], [600.0, 400.0]),
    );
    let offset = b.offset(raiz("lienzo"));
    assert!(cerca(offset[0], 500.0 / 1000.0 * 800.0), "{offset:?}");
    assert!(cerca(offset[1], 1200.0 / 2400.0 * 2600.0), "{offset:?}");
    assert_eq!(fase("lienzo"), ScrollPhase::Applied);
}

#[test]
fn p04_formulario_cuyos_datos_llegan_despues() {
    let _l = lock();
    let opc = Opc {
        posicion: true,
        ..Opc::default()
    };
    let mut a = arrancar(None, None, inventario_opc(mil(fijo), opc));
    mover(&mut a, "productos", [0.0, 5000.0]);
    let mut b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        inventario_opc(Vec::new(), opc),
    );
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
    assert_eq!(fase("productos"), ScrollPhase::WaitingContent);
    lista("productos").set(mil(fijo));
    b.frames(2);
    assert_eq!(b.offset(raiz("productos")), [0.0, 5000.0]);
    assert_eq!(fase("productos"), ScrollPhase::Applied);
}

#[test]
fn p05_fases_y_contadores() {
    let _l = lock();
    let mut a = arrancar(None, None, lienzo([400.0, 3000.0], [400.0, 600.0]));
    assert_eq!(
        manejo("lienzo").registration(),
        restore::Registration::Registered
    );
    assert_eq!(fase("lienzo"), ScrollPhase::Idle);
    mover(&mut a, "lienzo", [0.0, 100.0]);
    let carga = guardar(a, Modo::Memoria);
    let registry = RestorationRegistry::new(config());
    let Carga::Memoria(snapshot) = carga else {
        unreachable!()
    };
    registry.load(snapshot).unwrap();
    let mut b = iniciar_sin_frames(registry.clone(), lienzo([400.0, 3000.0], [400.0, 600.0]));
    assert_eq!(
        fase("lienzo"),
        ScrollPhase::WaitingLayout,
        "aplicar no mueve nada"
    );
    assert_eq!(b.offset(raiz("lienzo")), [0.0, 0.0]);
    b.frame();
    assert_eq!(fase("lienzo"), ScrollPhase::Applied);
    assert_eq!(registry.stats().scrolls_applied, 1);
    assert!(!manejo("lienzo").is_pending());
}

#[test]
fn p06_restore_false_no_participa() {
    let _l = lock();
    let vista = |ui: &mut UiContext<'_>| {
        let id = ui::view!(ui => Scroll { key: "privado", direction: "vertical", restore: false,
            width: 400, height: 600,
            Column { key: "c", Row { key: "alto", height: 3000, Text { key: "t", text: "·" } } }
        });
        anotar("privado", id);
    };
    let mut a = arrancar(None, None, vista);
    mover(&mut a, "privado", [0.0, 900.0]);
    let bytes = a.registry.save_bytes().unwrap();
    assert_eq!(&bytes[..4], b"NRS1", "sin scrolls no hay NRS4");
    let b = arrancar(Some(Carga::Bytes(bytes)), None, vista);
    assert_eq!(b.offset(raiz("privado")), [0.0, 0.0]);
}

#[test]
fn p07_sin_restauracion_no_registra_nada() {
    let _l = lock();
    olvidar();
    let mut config = ui::app::config(App::new("QA").root(|ui| {
        let id = ui
            .column()
            .scroll_y(engine::tree::ScrollMode::Auto)
            .height(600.0)
            .mount()
            .id();
        manejar("x", restore::scroll(ui, "x", id));
        manejar("y", restore::scroll_anchor(ui, "y", id));
    }));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    assert_eq!(manejo("x").registration(), restore::Registration::Disabled);
    assert_eq!(manejo("y").registration(), restore::Registration::Disabled);
    assert_eq!(manejo("x").phase(), ScrollPhase::Idle);
    tree.teardown();
}

/// Como `iniciar`, sin ningún frame.
fn iniciar_sin_frames(
    registry: RestorationRegistry,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    olvidar();
    let app = App::new("QA").restoration(registry.clone()).root(root);
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    Gen {
        config,
        tree,
        registry,
        viewport: VIEWPORT,
    }
}

// ============================================ B: elemento de referencia

#[test]
fn a01_eliminar_veinte_anteriores() {
    let _l = lock();
    for modo in MODOS {
        let carga = guardado_154(modo, variable);
        let b = arrancar(
            Some(carga),
            None,
            inventario(productos(21..=1000, variable)),
        );
        assert!(cerca(fila_en(&b, 154), Y154), "{modo:?}");
    }
}

#[test]
fn a02_lista_reordenada_sigue_la_identidad() {
    let _l = lock();
    let carga = guardado_154(Modo::Bytes, variable);
    let b = arrancar(
        Some(carga),
        None,
        inventario(productos((1..=1000).rev(), variable)),
    );
    assert!(cerca(fila_en(&b, 154), Y154), "{}", fila_en(&b, 154));
}

#[test]
fn a03_ancla_eliminada_usa_la_siguiente() {
    let _l = lock();
    let carga = guardado_154(Modo::Bytes, variable);
    let sin_154 = productos((1..=1000).filter(|id| *id != 154), variable);
    let b = arrancar(Some(carga), None, inventario(sin_154));
    // La 155 queda donde se veía: justo debajo de la 154.
    assert!(cerca(fila_en(&b, 155), Y154 + variable(154)));
}

#[test]
fn a04_sin_ninguna_ancla_usa_la_posicion_guardada() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(mil(fijo)));
    mover(&mut a, "productos", [0.0, 7650.0]);
    let carga = guardar(a, Modo::Bytes);
    let sin_vecinas = productos((1..=1000).filter(|id| !(140..=180).contains(id)), fijo);
    let opc = Opc {
        espera: true,
        manual: true,
        ..Opc::default()
    };
    let mut b = arrancar(Some(carga), None, inventario_opc(sin_vecinas, opc));
    assert_eq!(fase("productos"), ScrollPhase::WaitingContent, "retenida");
    soltar("productos", false);
    b.frames(2);
    assert_eq!(b.offset(raiz("productos")), [0.0, 7650.0]);
    assert_eq!(fase("productos"), ScrollPhase::Applied);
    assert_eq!(b.registry.stats().scrolls_fallback, 1);
}

#[test]
fn a05_lista_mas_corta_se_ajusta() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(mil(fijo)));
    mover(&mut a, "productos", [0.0, 45000.0]);
    let carga = guardar(a, Modo::Bytes);
    let b = arrancar(Some(carga), None, inventario(productos(1..=300, fijo)));
    let max = 300.0 * 50.0 - 600.0;
    assert_eq!(b.offset(raiz("productos")), [0.0, max]);
}

#[test]
fn a06_otras_alturas_conservan_la_referencia() {
    let _l = lock();
    let carga = guardado_154(Modo::Bytes, variable);
    let b = arrancar(Some(carga), None, inventario(mil(fijo)));
    assert!(cerca(fila_en(&b, 154), Y154));
}

#[test]
fn a07_rotacion_conserva_la_referencia() {
    let _l = lock();
    let opc = Opc {
        pantalla: true,
        ..Opc::default()
    };
    let mut a = arrancar(None, None, inventario_opc(mil(variable), opc));
    ver(&mut a, 154, Y154);
    let carga = guardar(a, Modo::Bytes);
    let registry = RestorationRegistry::new(config());
    let Carga::Bytes(bytes) = carga else {
        unreachable!()
    };
    registry.load_bytes(&bytes).unwrap();
    let mut b = iniciar_sin_frames(registry, inventario_opc(mil(variable), opc));
    b.viewport = [800.0, 360.0];
    b.frames(3);
    assert!(cerca(fila_en(&b, 154), Y154), "{}", fila_en(&b, 154));
}

fn grande(id: i64) -> f32 {
    variable(id) * 1.5
}

#[test]
fn a08_densidad_o_fuente_mayor() {
    let _l = lock();
    let carga = guardado_154(Modo::Bytes, variable);
    let b = arrancar(Some(carga), None, inventario(mil(grande)));
    assert!(cerca(fila_en(&b, 154), Y154));
}

#[test]
fn a09_fila_parcialmente_visible() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(mil(variable)));
    ver(&mut a, 154, -30.0);
    let b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        inventario(productos((1..=1000).rev(), variable)),
    );
    assert!(cerca(fila_en(&b, 154), -30.0), "{}", fila_en(&b, 154));
}

#[test]
fn a10_al_final_de_la_lista() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(mil(fijo)));
    let max = a.tree.scroll_max(raiz("productos"));
    mover(&mut a, "productos", max);
    let b = arrancar(Some(guardar(a, Modo::Bytes)), None, inventario(mil(fijo)));
    assert_eq!(b.offset(raiz("productos")), max);
}

#[test]
fn a11_lista_vacia_definitiva_termina_sin_bucles() {
    let _l = lock();
    let opc = Opc {
        espera: true,
        manual: true,
        ..Opc::default()
    };
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), opc),
    );
    b.frames(5);
    assert_eq!(fase("productos"), ScrollPhase::WaitingContent);
    soltar("productos", false);
    // Decide en el frame siguiente a la suelta, con las filas ya drenadas.
    b.frame();
    assert_eq!(fase("productos"), ScrollPhase::WaitingContent);
    b.frame();
    assert_eq!(fase("productos"), ScrollPhase::Discarded);
    assert_eq!(b.registry.stats().scrolls_discarded, 1);
    let size = Size {
        width: VIEWPORT[0],
        height: VIEWPORT[1],
    };
    assert!(!b.tree.needs_layout(size), "no pide más layouts");
    // Los datos que llegan después ya no mueven nada.
    lista("productos").set(mil(fijo));
    b.frames(2);
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
}

/// Dos listas con las mismas claves dentro del mismo scroll.
fn dos_listas(ui: &mut UiContext<'_>) {
    let disponibles = senal("disponibles", productos(1..=40, fijo));
    let reservados = senal("reservados", productos(1..=40, fijo));
    let id = ui::view!(ui => Scroll {
        key: "productos", direction: "vertical", width: 400, height: 600,
        Column { key: "filas", width: "100%",
            for p in disponibles, key = p.id { Fila { key: "fila", alto: { p.alto } } }
            for p in reservados, key = p.id { Fila { key: "fila", alto: { p.alto } } }
        }
    });
    anotar("productos", id);
}

fn reservado_en(g: &Gen, id: i64) -> f32 {
    let scroll = raiz("productos");
    let column = g.tree.children(scroll)[0];
    let contenedores: Vec<WidgetId> = g.tree.children(column).to_vec();
    let lista = lista("reservados").get();
    let index = lista.iter().position(|p| p.id == id).unwrap();
    // El segundo `for` es el segundo contenedor con filas.
    let con_filas: Vec<WidgetId> = contenedores
        .into_iter()
        .filter(|c| !g.tree.children(*c).is_empty())
        .collect();
    let fila = g.tree.children(con_filas[1])[index];
    en_contenido(g, fila, scroll).unwrap() - g.offset(scroll)[1]
}

#[test]
fn a12_dos_listas_con_las_mismas_claves() {
    let _l = lock();
    let mut a = arrancar(None, None, dos_listas);
    // Reservado 10 arriba del todo, a 12 px.
    let y = reservado_en(&a, 10);
    mover(&mut a, "productos", [0.0, y - 12.0]);
    assert!(cerca(reservado_en(&a, 10), 12.0));
    let b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        |ui: &mut UiContext<'_>| {
            let disponibles = senal("disponibles", productos(1..=60, fijo));
            let reservados = senal("reservados", productos(1..=40, fijo));
            let id = ui::view!(ui => Scroll {
                key: "productos", direction: "vertical", width: 400, height: 600,
                Column { key: "filas", width: "100%",
                    for p in disponibles, key = p.id { Fila { key: "fila", alto: { p.alto } } }
                    for p in reservados, key = p.id { Fila { key: "fila", alto: { p.alto } } }
                }
            });
            anotar("productos", id);
        },
    );
    // Veinte disponibles más arriba: el reservado 10 sigue en su sitio.
    assert!(
        cerca(reservado_en(&b, 10), 12.0),
        "{}",
        reservado_en(&b, 10)
    );
}

#[derive(Clone, PartialEq)]
struct Codigo {
    codigo: String,
    alto: f32,
}

fn por_codigo(ui: &mut UiContext<'_>, codigos: Vec<String>, estable: bool) {
    let filas = Signal::new(
        codigos
            .into_iter()
            .map(|codigo| Codigo { codigo, alto: 50.0 })
            .collect::<Vec<_>>(),
    );
    let id = if estable {
        ui::view!(ui => Scroll { key: "codigos", direction: "vertical", width: 400, height: 600,
            Column { key: "filas", width: "100%",
                for c in filas, key = restore::StableKey::new(c.codigo.clone()) { Fila { key: "fila", alto: { c.alto } } }
            }
        })
    } else {
        ui::view!(ui => Scroll { key: "codigos", direction: "vertical", width: 400, height: 600,
            Column { key: "filas", width: "100%",
                for c in filas, key = c.codigo.clone() { Fila { key: "fila", alto: { c.alto } } }
            }
        })
    };
    anotar("codigos", id);
}

fn codigos(desde: usize, hasta: usize) -> Vec<String> {
    (desde..hasta)
        .map(|n| format!("QA013H-COD-{n:04}"))
        .collect()
}

#[test]
fn a13_stable_key_sigue_a_la_fila() {
    let _l = lock();
    let mut a = arrancar(None, None, |ui: &mut UiContext<'_>| {
        por_codigo(ui, codigos(100, 400), true)
    });
    mover(&mut a, "codigos", [0.0, 2510.0]);
    // 20 códigos nuevos al principio.
    let mut nuevos = codigos(0, 20);
    nuevos.extend(codigos(100, 400));
    let b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        move |ui: &mut UiContext<'_>| por_codigo(ui, nuevos, true),
    );
    assert!(cerca(b.offset(raiz("codigos"))[1], 2510.0 + 20.0 * 50.0));
}

#[test]
fn a14_clave_de_texto_sin_stable_key_usa_la_posicion() {
    let _l = lock();
    let mut a = arrancar(None, None, |ui: &mut UiContext<'_>| {
        por_codigo(ui, codigos(100, 400), false)
    });
    mover(&mut a, "codigos", [0.0, 2510.0]);
    let bytes = a.registry.save_bytes().unwrap();
    let mut nuevos = codigos(0, 20);
    nuevos.extend(codigos(100, 400));
    let b = arrancar(
        Some(Carga::Bytes(bytes)),
        None,
        move |ui: &mut UiContext<'_>| por_codigo(ui, nuevos, false),
    );
    // Sin identidad persistente no hay anclas: vuelve la posición, no la fila.
    assert!(cerca(b.offset(raiz("codigos"))[1], 2510.0));
}

// ============================================ C: contenido asíncrono

fn con_espera() -> Opc {
    Opc {
        espera: true,
        manual: true,
        ..Opc::default()
    }
}

#[test]
fn c01_respuesta_inmediata() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, variable)),
        None,
        move |ui: &mut UiContext<'_>| {
            montar_inventario(ui, mil(variable), con_espera());
            // La respuesta llega en el mismo montaje.
            soltar("productos", false);
        },
    );
    b.frames(2);
    assert!(cerca(fila_en(&b, 154), Y154));
    assert_eq!(fase("productos"), ScrollPhase::Applied);
}

#[test]
fn c02_respuesta_demorada() {
    let _l = lock();
    for modo in MODOS {
        let mut b = arrancar(
            Some(guardado_154(modo, variable)),
            None,
            inventario_opc(Vec::new(), con_espera()),
        );
        for _ in 0..20 {
            b.frame();
            assert_eq!(fase("productos"), ScrollPhase::WaitingContent);
            assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
        }
        lista("productos").set(mil(variable));
        soltar("productos", false);
        b.frames(2);
        assert!(cerca(fila_en(&b, 154), Y154), "{modo:?}");
        assert_eq!(fase("productos"), ScrollPhase::Applied);
    }
}

#[test]
fn c03_resultados_parciales_piden_mas() {
    let _l = lock();
    let opc = Opc {
        manual: true,
        ..Opc::default()
    };
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), opc),
    );
    assert!(!manejo("productos").wants_more() || fase("productos") == ScrollPhase::WaitingContent);
    lista("productos").set(productos(1..=100, fijo));
    b.frames(2);
    assert!(
        manejo("productos").wants_more(),
        "el 154 no está entre los 100"
    );
    lista("productos").set(productos(1..=200, fijo));
    b.frames(2);
    assert!(!manejo("productos").wants_more());
    assert!(cerca(fila_en(&b, 154), Y154));
}

#[test]
fn c04_paginacion_con_espera() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), con_espera()),
    );
    let mut paginas = 0;
    // La app carga páginas de 50 mientras falte el ancla, sin soltar la espera.
    while manejo("productos").wants_more() || lista("productos").get().is_empty() {
        paginas += 1;
        lista("productos").set(productos(1..=50 * paginas, fijo));
        b.frames(2);
        assert_eq!(
            b.offset(raiz("productos")),
            [0.0, 0.0],
            "retenida no se mueve"
        );
        let falta = !lista("productos").get().iter().any(|p| p.id == 154);
        if !falta {
            break;
        }
    }
    assert_eq!(paginas, 4);
    soltar("productos", false);
    b.frames(2);
    assert!(cerca(fila_en(&b, 154), Y154));
}

#[test]
fn c05_error_de_red_y_reintento() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), con_espera()),
    );
    // El primer intento falla: la app conserva la espera y no escribe datos.
    b.frames(10);
    assert_eq!(fase("productos"), ScrollPhase::WaitingContent);
    // El reintento funciona.
    lista("productos").set(mil(fijo));
    soltar("productos", false);
    b.frames(2);
    assert!(cerca(fila_en(&b, 154), Y154));
}

#[test]
fn c06_coleccion_sustituida_entera() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(mil(fijo)));
    mover(&mut a, "productos", [0.0, 7650.0]);
    let mut b = arrancar(
        Some(guardar(a, Modo::Bytes)),
        None,
        inventario_opc(Vec::new(), con_espera()),
    );
    lista("productos").set(productos(5001..=6000, fijo));
    soltar("productos", false);
    b.frames(2);
    assert_eq!(
        b.offset(raiz("productos")),
        [0.0, 7650.0],
        "posición guardada"
    );
    assert_eq!(fase("productos"), ScrollPhase::Applied);
}

#[test]
fn c07_solicitud_cancelada_descarta() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), con_espera()),
    );
    soltar("productos", true);
    b.frame();
    assert_eq!(fase("productos"), ScrollPhase::Discarded);
    lista("productos").set(mil(fijo));
    b.frames(2);
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
}

#[test]
fn c08_el_usuario_se_mueve_antes_de_los_datos() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(productos(1..=30, fijo), con_espera()),
    );
    mover(&mut b, "productos", [0.0, 300.0]);
    assert_eq!(fase("productos"), ScrollPhase::Cancelled);
    lista("productos").set(mil(fijo));
    soltar("productos", false);
    b.frames(3);
    assert_eq!(
        b.offset(raiz("productos")),
        [0.0, 300.0],
        "manda el usuario"
    );
    assert_eq!(b.registry.stats().scrolls_cancelled, 1);
}

#[test]
fn c09_capturar_mientras_espera_conserva_lo_guardado() {
    let _l = lock();
    for modo in MODOS {
        let b = arrancar(
            Some(guardado_154(modo, variable)),
            None,
            inventario_opc(Vec::new(), con_espera()),
        );
        // Android guarda el estado mientras la lista sigue vacía.
        let c = arrancar(Some(guardar(b, modo)), None, inventario(mil(variable)));
        assert!(cerca(fila_en(&c, 154), Y154), "{modo:?}");
    }
}

#[test]
fn c10_esperar_no_pide_frames() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), con_espera()),
    );
    let size = Size {
        width: VIEWPORT[0],
        height: VIEWPORT[1],
    };
    for _ in 0..10 {
        b.frame();
        assert!(!b.tree.needs_layout(size), "esperar no invalida el layout");
    }
}

// ============================================ D: interacción

#[test]
fn i01_rueda_cancela_la_espera() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(
            productos(1..=100, fijo),
            Opc {
                manual: true,
                ..Opc::default()
            },
        ),
    );
    assert_eq!(fase("productos"), ScrollPhase::WaitingContent);
    let antes = b.offset(raiz("productos"));
    let _ = b.tree.scroll_by(raiz("productos"), 0.0, -120.0);
    b.frame();
    assert_eq!(fase("productos"), ScrollPhase::Cancelled);
    let movido = b.offset(raiz("productos"));
    assert!(movido[1] < antes[1]);
    lista("productos").set(mil(fijo));
    b.frames(3);
    assert_eq!(
        b.offset(raiz("productos")),
        movido,
        "el ancla tardía no devuelve al usuario"
    );
}

#[test]
fn i02_scroll_programatico_cancela() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(
            productos(1..=100, fijo),
            Opc {
                manual: true,
                ..Opc::default()
            },
        ),
    );
    let _ = b.tree.scroll_to(raiz("productos"), 0.0, 0.0);
    b.frame();
    assert_eq!(fase("productos"), ScrollPhase::Cancelled);
    lista("productos").set(mil(fijo));
    b.frames(3);
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
}

#[test]
fn i03_teclado_fin_cancela() {
    let _l = lock();
    // Retenida: aún no se aplicó nada y el desplazamiento sigue en cero.
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(mil(fijo), con_espera()),
    );
    b.tree
        .scroll_to_end(raiz("productos"), engine::tree::Axis::Y);
    b.frame();
    assert_eq!(fase("productos"), ScrollPhase::Cancelled);
    soltar("productos", false);
    b.frames(3);
    assert_eq!(
        b.offset(raiz("productos")),
        b.tree.scroll_max(raiz("productos"))
    );
}

#[test]
fn i04_despues_de_aplicar_manda_el_usuario() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(
            mil(fijo),
            Opc {
                manual: true,
                ..Opc::default()
            },
        ),
    );
    assert_eq!(fase("productos"), ScrollPhase::Applied);
    mover(&mut b, "productos", [0.0, 100.0]);
    // Más layouts: filas nuevas al final.
    lista("productos").set(productos(1..=1200, fijo));
    b.frames(3);
    assert_eq!(b.offset(raiz("productos")), [0.0, 100.0]);
}

#[test]
fn i05_no_se_restaura_una_animacion() {
    let _l = lock();
    let mut a = arrancar(None, None, inventario(mil(fijo)));
    let scroll = raiz("productos");
    let _ =
        a.tree
            .scroll_to_with_behavior(scroll, [0.0, 9000.0], engine::tree::ScrollBehavior::Smooth);
    a.frame();
    let en_vuelo = a.offset(scroll);
    let b = arrancar(Some(guardar(a, Modo::Bytes)), None, inventario(mil(fijo)));
    let mut b = b;
    let scroll = raiz("productos");
    assert_eq!(
        b.offset(scroll),
        en_vuelo,
        "solo el desplazamiento, sin la animación"
    );
    assert!(
        !b.tree.cancel_smooth_scroll(scroll),
        "ninguna animación en curso"
    );
    b.frames(3);
    assert_eq!(b.offset(scroll), en_vuelo);
}

#[test]
fn i06_capturar_tras_cancelar_guarda_lo_actual() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(
            productos(1..=100, fijo),
            Opc {
                manual: true,
                ..Opc::default()
            },
        ),
    );
    mover(&mut b, "productos", [0.0, 450.0]);
    assert_eq!(fase("productos"), ScrollPhase::Cancelled);
    let c = arrancar(Some(guardar(b, Modo::Bytes)), None, inventario(mil(fijo)));
    assert_eq!(c.offset(raiz("productos")), [0.0, 450.0]);
}

#[test]
fn i07_cancelar_desde_la_app() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(
            Vec::new(),
            Opc {
                manual: true,
                ..Opc::default()
            },
        ),
    );
    manejo("productos").cancel();
    assert_eq!(fase("productos"), ScrollPhase::Cancelled);
    lista("productos").set(mil(fijo));
    b.frames(2);
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
}

// ============================================ E: navegación

/// Lista de `n` filas fijas en una página, anotada como `nombre`.
fn pagina_lista(ui: &mut UiContext<'_>, nombre: &str, n: i64) {
    let filas = senal(nombre, productos(1..=n, fijo));
    let id = ui::view!(ui => Scroll {
        key: "lista", direction: "vertical", width: 400, height: 600,
        Column { key: "filas", width: "100%",
            for p in filas, key = p.id { Fila { key: "fila", alto: { p.alto } } }
        }
    });
    anotar(nombre, id);
}

fn permitir(params: &str) -> Option<String> {
    (params.len() <= 4 && params.bytes().all(|b| b.is_ascii_digit())).then(|| params.to_owned())
}

fn navegacion() -> Navigator {
    let nav = Navigator::new();
    nav.route("clientes", |ui, params| {
        pagina_lista(ui, &format!("clientes{params}"), 1000)
    });
    nav.route("cliente", |ui, params| {
        pagina_lista(ui, &format!("cliente{params}"), 60)
    });
    nav.route("privada", |ui, _| pagina_lista(ui, "privada", 200));
    nav.restore_with("clientes", permitir);
    nav.restore_with("cliente", permitir);
    nav.no_restore("privada");
    nav.start("clientes");
    nav.without_transition();
    nav
}

fn y(g: &Gen, nombre: &str) -> f32 {
    g.offset(raiz(nombre))[1]
}

fn mover_y(g: &mut Gen, nombre: &str, valor: f32) {
    mover(g, nombre, [0.0, valor]);
    assert_eq!(y(g, nombre), valor);
}

#[test]
fn n01_clientes_cliente_clientes_y_vuelta_atras() {
    let _l = lock();
    for modo in MODOS {
        let nav = navegacion();
        let mut a = arrancar(None, Some(nav.clone()), |_| {});
        mover_y(&mut a, "clientes", 350.0);
        nav.push_with("cliente", "154");
        a.frames(3);
        mover_y(&mut a, "cliente154", 820.0);
        nav.push_with("clientes", "2");
        a.frames(3);
        mover_y(&mut a, "clientes2", 1200.0);
        let nav = navegacion();
        let mut b = arrancar(Some(guardar(a, modo)), Some(nav.clone()), |_| {});
        assert_eq!(y(&b, "clientes2"), 1200.0, "{modo:?}");
        assert!(nav.pop());
        b.frames(3);
        assert_eq!(y(&b, "cliente154"), 820.0, "{modo:?}");
        assert!(nav.pop());
        b.frames(3);
        assert_eq!(y(&b, "clientes"), 350.0, "{modo:?}");
    }
}

#[test]
fn n02_cubrir_y_volver_conserva_el_scroll_en_proceso() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    mover_y(&mut a, "clientes", 4321.0);
    nav.push_with("cliente", "7");
    a.frames(3);
    assert!(nav.pop());
    a.frames(3);
    assert_eq!(
        y(&a, "clientes"),
        4321.0,
        "cubrir con display:none no la reinicia"
    );
}

#[test]
fn n03_dos_instancias_de_la_misma_ruta() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    nav.push_with("cliente", "5");
    a.frames(3);
    mover_y(&mut a, "cliente5", 100.0);
    nav.push_with("cliente", "5");
    a.frames(3);
    // Misma ruta y parámetros: la segunda instancia se anota igual.
    mover_y(&mut a, "cliente5", 900.0);
    let nav = navegacion();
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), Some(nav.clone()), |_| {});
    assert_eq!(y(&b, "cliente5"), 900.0);
    assert!(nav.pop());
    b.frames(3);
    assert_eq!(y(&b, "cliente5"), 100.0, "cada instancia conserva el suyo");
}

#[test]
fn n04_replace_no_hereda_el_scroll() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    nav.push_with("cliente", "8");
    a.frames(3);
    mover_y(&mut a, "cliente8", 700.0);
    nav.replace("cliente");
    a.frames(3);
    assert_eq!(y(&a, "cliente"), 0.0, "la instancia nueva empieza arriba");
    mover_y(&mut a, "cliente", 250.0);
    let nav = navegacion();
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("cliente"));
    assert_eq!(y(&b, "cliente"), 250.0);
    assert!(nav.pop());
    b.frames(3);
    assert_eq!(y(&b, "clientes"), 0.0);
}

#[test]
fn n05_ruta_privada_fuera_de_la_captura() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    mover_y(&mut a, "clientes", 500.0);
    let sin = cuantos_scrolls(&a.registry.save_bytes().unwrap());
    nav.push("privada");
    a.frames(3);
    mover_y(&mut a, "privada", 2000.0);
    let bytes = a.registry.save_bytes().unwrap();
    assert_eq!(
        cuantos_scrolls(&bytes),
        sin,
        "la privada no aporta su scroll"
    );
    let nav = navegacion();
    let b = arrancar(Some(Carga::Bytes(bytes)), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("clientes"));
    assert_eq!(y(&b, "clientes"), 500.0);
}

#[test]
fn n06_parametros_rechazados_no_restauran() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    nav.push_with("cliente", "abc");
    a.frames(3);
    mover_y(&mut a, "clienteabc", 300.0);
    let nav = navegacion();
    let b = arrancar(Some(guardar(a, Modo::Bytes)), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("clientes"));
    assert_eq!(y(&b, "clientes"), 0.0);
}

#[test]
fn n07_pagina_pendiente_se_restaura_al_mostrarse() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    mover_y(&mut a, "clientes", 650.0);
    nav.push_with("cliente", "3");
    a.frames(3);
    let nav = navegacion();
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), Some(nav.clone()), |_| {});
    // La cubierta no se monta hasta volver.
    assert!(RAICES.with(|r| !r.borrow().iter().any(|(n, _)| n == "clientes")));
    assert!(nav.pop());
    b.frames(3);
    assert_eq!(y(&b, "clientes"), 650.0);
}

#[test]
fn n08_atras_por_varias_paginas() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    let mut esperado = Vec::new();
    for n in 1..=5 {
        let params = n.to_string();
        nav.push_with("cliente", params.clone());
        a.frames(3);
        let valor = 100.0 * n as f32;
        mover_y(&mut a, &format!("cliente{params}"), valor);
        esperado.push((params, valor));
    }
    let nav = navegacion();
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), Some(nav.clone()), |_| {});
    for (params, valor) in esperado.into_iter().rev() {
        assert_eq!(
            y(&b, &format!("cliente{params}")),
            valor,
            "cliente {params}"
        );
        assert!(nav.pop());
        b.frames(3);
    }
}

#[test]
fn n09_otra_cuenta_descarta() {
    let _l = lock();
    let carga = guardado_154(Modo::Bytes, fijo);
    let Carga::Bytes(bytes) = carga else {
        unreachable!()
    };
    let registry = RestorationRegistry::new(Config::new("qa013h").owner("cuenta-2"));
    let _ = registry.load_bytes(&bytes);
    let b = iniciar(registry, None, inventario(mil(fijo)));
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
}

#[test]
fn n10_cambio_de_cuenta_en_caliente() {
    let _l = lock();
    let mut b = arrancar(
        Some(guardado_154(Modo::Bytes, fijo)),
        None,
        inventario_opc(Vec::new(), con_espera()),
    );
    b.registry.change_owner("cuenta-2");
    lista("productos").set(mil(fijo));
    soltar("productos", false);
    b.frames(3);
    assert_eq!(
        b.offset(raiz("productos")),
        [0.0, 0.0],
        "lo de la cuenta anterior no se aplica"
    );
    let bytes = b.registry.save_bytes().unwrap();
    let c = arrancar_con(
        Config::new("qa013h").owner("cuenta-2"),
        Some(Carga::Bytes(bytes)),
        None,
        inventario(mil(fijo)),
    );
    assert_eq!(c.offset(raiz("productos")), [0.0, 0.0]);
}

#[test]
fn n11_otra_version_descarta() {
    let _l = lock();
    let Carga::Bytes(bytes) = guardado_154(Modo::Bytes, fijo) else {
        unreachable!()
    };
    let registry =
        RestorationRegistry::new(Config::new("qa013h").owner("cuenta-1").version("2.0.0"));
    let _ = registry.load_bytes(&bytes);
    let b = iniciar(registry, None, inventario(mil(fijo)));
    assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
}

// ============================================ F: identidad y anidados

#[test]
fn f01_dos_listas_hermanas_no_se_mezclan() {
    let _l = lock();
    let vista = |ui: &mut UiContext<'_>| {
        for nombre in ["izquierda", "derecha"] {
            let _ = ui.with_key(nombre, |ui| pagina_lista(ui, nombre, 300));
        }
    };
    let mut a = arrancar(None, None, vista);
    mover_y(&mut a, "izquierda", 1000.0);
    mover_y(&mut a, "derecha", 3000.0);
    let b = arrancar(Some(guardar(a, Modo::Bytes)), None, vista);
    assert_eq!(y(&b, "izquierda"), 1000.0);
    assert_eq!(y(&b, "derecha"), 3000.0);
}

#[test]
fn f02_misma_clave_en_el_mismo_scope_es_ambigua() {
    let _l = lock();
    let vista = |ui: &mut UiContext<'_>| {
        let a = ui
            .column()
            .scroll_y(engine::tree::ScrollMode::Auto)
            .height(300.0)
            .mount()
            .id();
        let b = ui
            .column()
            .scroll_y(engine::tree::ScrollMode::Auto)
            .height(300.0)
            .mount()
            .id();
        manejar("a", restore::scroll(ui, "doble", a));
        manejar("b", restore::scroll(ui, "doble", b));
        // Un tercero, sin conflicto, sí participa.
        let c = ui
            .column()
            .scroll_y(engine::tree::ScrollMode::Auto)
            .height(300.0)
            .mount()
            .id();
        manejar("c", restore::scroll(ui, "unico", c));
    };
    let a = arrancar(None, None, vista);
    assert_eq!(
        manejo("a").registration(),
        restore::Registration::Registered
    );
    assert_eq!(manejo("b").registration(), restore::Registration::Ambiguous);
    assert_eq!(
        manejo("c").registration(),
        restore::Registration::Registered
    );
    let bytes = a.registry.save_bytes().unwrap();
    assert_eq!(cuantos_scrolls(&bytes), 1, "solo el no ambiguo");
}

/// Contenido de ancho fijo: en un `Row`, un hijo encoge salvo `shrink(0)`.
#[ui::component]
fn Tarjetas(ui: &mut UiContext<'_>, ancho: f32) -> WidgetId {
    ui.row().width(ancho).height(80.0).shrink(0.0).mount().id()
}

#[ui::component]
fn Carrusel(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let id = ui::view!(ui => Scroll { key: "carrusel", direction: "horizontal", width: 400, height: 80,
        Tarjetas { key: "tarjetas", ancho: { 3000.0_f32 } }
    });
    anotar(&nombre, id);
    id
}

#[derive(Clone, PartialEq)]
struct Seccion {
    id: i64,
    nombre: String,
}

fn secciones(ui: &mut UiContext<'_>) {
    let filas = Signal::new(
        (1..=10)
            .map(|id| Seccion {
                id,
                nombre: format!("carrusel{id}"),
            })
            .collect::<Vec<_>>(),
    );
    let id = ui::view!(ui => Scroll { key: "secciones", direction: "vertical", width: 400, height: 600,
        Column { key: "filas", width: "100%",
            for s in filas, key = s.id { Carrusel { key: "c", nombre: { s.nombre.clone() } } }
        }
    });
    anotar("secciones", id);
}

#[test]
fn f03_carruseles_horizontales_dentro_de_una_lista() {
    let _l = lock();
    let mut a = arrancar(None, None, secciones);
    mover(&mut a, "carrusel3", [500.0, 0.0]);
    mover(&mut a, "carrusel7", [1500.0, 0.0]);
    mover_y(&mut a, "secciones", 200.0);
    let b = arrancar(Some(guardar(a, Modo::Bytes)), None, secciones);
    assert_eq!(b.offset(raiz("carrusel3")), [500.0, 0.0]);
    assert_eq!(b.offset(raiz("carrusel7")), [1500.0, 0.0]);
    assert_eq!(b.offset(raiz("carrusel1")), [0.0, 0.0]);
    assert_eq!(y(&b, "secciones"), 200.0);
}

fn anidado(ui: &mut UiContext<'_>) {
    let id = ui::view!(ui => Scroll { key: "externo", direction: "vertical", width: 400, height: 600,
        Column { key: "c", width: "100%",
            Row { key: "cabecera", height: 700, Text { key: "t", text: "·" } }
            Scroll { key: "interno", direction: "vertical", width: 400, height: 300,
                Column { key: "ci", Row { key: "largo", height: 2000, Text { key: "t2", text: "·" } } }
            }
            Row { key: "pie", height: 700, Text { key: "t3", text: "·" } }
        }
    });
    anotar("externo", id);
    let column = ui.tree().children(id)[0];
    anotar("interno", ui.tree().children(column)[1]);
}

#[test]
fn f04_vertical_dentro_de_vertical() {
    let _l = lock();
    let mut a = arrancar(None, None, anidado);
    mover_y(&mut a, "interno", 1234.0);
    mover_y(&mut a, "externo", 456.0);
    let b = arrancar(Some(guardar(a, Modo::Bytes)), None, anidado);
    assert_eq!(y(&b, "interno"), 1234.0);
    assert_eq!(y(&b, "externo"), 456.0);
}

#[test]
fn f05_componentes_repetidos_en_scopes_propios() {
    let _l = lock();
    let vista = |ui: &mut UiContext<'_>| {
        for n in 1..=3 {
            let nombre = format!("bloque{n}");
            let _ = ui.with_key(&nombre, |ui| {
                let _ = ui::view!(ui => Column { key: "b", Carrusel { key: "c", nombre: { nombre.clone() } } });
            });
        }
    };
    let mut a = arrancar(None, None, vista);
    mover(&mut a, "bloque2", [800.0, 0.0]);
    let b = arrancar(Some(guardar(a, Modo::Bytes)), None, vista);
    assert_eq!(b.offset(raiz("bloque1")), [0.0, 0.0]);
    assert_eq!(b.offset(raiz("bloque2")), [800.0, 0.0]);
    assert_eq!(b.offset(raiz("bloque3")), [0.0, 0.0]);
}

// ============================================ G: privacidad

fn contiene(bytes: &[u8], texto: &str) -> bool {
    bytes.windows(texto.len()).any(|w| w == texto.as_bytes())
}

#[test]
fn s01_ni_claves_ni_contenido_en_la_captura() {
    let _l = lock();
    let mut a = arrancar(None, None, |ui: &mut UiContext<'_>| {
        por_codigo(ui, codigos(100, 400), true)
    });
    mover(&mut a, "codigos", [0.0, 2510.0]);
    let bytes = a.registry.save_bytes().unwrap();
    assert_eq!(&bytes[..4], b"NRS4");
    assert!(!contiene(&bytes, "QA013H"), "ninguna clave de fila");
    assert!(!contiene(&bytes, "COD-0150"));
    assert_eq!(cuantos_scrolls(&bytes), 1);
}

#[test]
fn s02_debug_sin_datos() {
    let _l = lock();
    let mut a = arrancar(None, None, |ui: &mut UiContext<'_>| {
        por_codigo(ui, codigos(100, 400), true)
    });
    mover(&mut a, "codigos", [0.0, 2510.0]);
    let snapshot = a.registry.capture().unwrap();
    let texto = format!("{snapshot:?} {:?}", a.registry.stats());
    assert!(!texto.contains("QA013H"));
    assert!(!texto.contains("2510"), "ni el desplazamiento");
}

#[test]
fn s03_bytes_alterados_no_mueven_nada() {
    let _l = lock();
    let Carga::Bytes(good) = guardado_154(Modo::Bytes, fijo) else {
        unreachable!()
    };
    let mut probados = 0;
    for at in (12..good.len()).step_by(7) {
        let mut bytes = good.clone();
        bytes[at] ^= 0x5a;
        let registry = RestorationRegistry::new(config());
        if registry.load_bytes(&bytes).is_ok() {
            continue;
        }
        probados += 1;
        let b = iniciar(registry, None, inventario(mil(fijo)));
        assert_eq!(b.offset(raiz("productos")), [0.0, 0.0]);
    }
    assert!(probados > 5);
}

// ============================================ H: desmontaje y fugas

#[test]
fn u01_scroll_desmontado_no_se_guarda_ni_se_aplica() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    mover_y(&mut a, "clientes", 50.0);
    nav.push_with("cliente", "9");
    a.frames(3);
    mover_y(&mut a, "cliente9", 600.0);
    assert_eq!(cuantos_scrolls(&a.registry.save_bytes().unwrap()), 2);
    assert!(nav.pop());
    a.frames(3);
    let bytes = a.registry.save_bytes().unwrap();
    assert_eq!(cuantos_scrolls(&bytes), 1, "solo el de `clientes`");
    let nav = navegacion();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), Some(nav.clone()), |_| {});
    nav.push_with("cliente", "9");
    b.frames(3);
    assert_eq!(y(&b, "cliente9"), 0.0, "una página nueva empieza arriba");
}

#[test]
fn u02_cien_generaciones_sin_fugas() {
    let _l = lock();
    let mut carga = None;
    for n in 0..100 {
        let mut g = arrancar(carga.take(), None, inventario(mil(fijo)));
        let esperado = if n == 0 { 0.0 } else { (n - 1) as f32 * 10.0 };
        assert_eq!(y(&g, "productos"), esperado, "generación {n}");
        mover_y(&mut g, "productos", n as f32 * 10.0);
        let bytes = g.registry.save_bytes().unwrap();
        assert!(bytes.len() < 400, "{}", bytes.len());
        carga = Some(Carga::Bytes(bytes));
    }
}

#[test]
fn u03_el_manejo_sobrevive_al_arbol() {
    let _l = lock();
    let a = arrancar(None, None, lienzo([400.0, 3000.0], [400.0, 600.0]));
    let handle = manejo("lienzo");
    drop(a);
    olvidar();
    assert_eq!(handle.phase(), ScrollPhase::Idle);
    assert!(!handle.is_pending());
    handle.cancel();
}

// ============================================ V: VirtualList

struct Virtual {
    list: VirtualList<i64, WidgetId>,
    items: Vec<Prod>,
}

thread_local! {
    static VIRTUAL: RefCell<Option<Virtual>> = const { RefCell::new(None) };
}

fn fila_virtual(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    _key: &i64,
    p: &Prod,
) -> WidgetId {
    let style = Style {
        size: Size {
            width: percent(1.0),
            height: length(p.alto),
        },
        flex_shrink: 0.0,
        ..Style::default()
    };
    let row = tree.create_widget(parent, style, Paint::None);
    scope.own_in(tree, row).expect("fila en su scope")
}

fn sin_cambio(_tree: &mut WidgetTree, _handle: &mut WidgetId, _p: &Prod) {}

fn virtual_inv(
    items: Vec<Prod>,
    con_clave: bool,
) -> impl for<'a> FnOnce(&mut UiContext<'a>) + 'static {
    move |ui: &mut UiContext<'_>| {
        let montar = move |ui: &mut UiContext<'_>| {
            let id = ui
                .column()
                .scroll_y(engine::tree::ScrollMode::Auto)
                .width(400.0)
                .height(600.0)
                .mount()
                .id();
            manejar("virtual", restore::scroll_anchor(ui, "virtual", id));
            let scope = ui.scope().clone();
            let list = VirtualList::mount(
                ui.tree_mut(),
                &scope,
                id,
                VirtualListOptions::new(50.0, 0.0, 2),
            );
            anotar("virtual", id);
            VIRTUAL.with(|v| *v.borrow_mut() = Some(Virtual { list, items }));
        };
        if con_clave {
            let _ = ui.with_key("inventario", montar);
        } else {
            montar(ui);
        }
    }
}

/// Lo que hace la app en cada frame: sincroniza con el desplazamiento actual
/// y avisa a la restauración; si esta movió el scroll, vuelve a sincronizar.
fn vsync(g: &mut Gen) -> bool {
    let scroll = raiz("virtual");
    let mut movido = false;
    for _ in 0..3 {
        let offset = g.offset(scroll)[1];
        VIRTUAL.with(|v| {
            let mut v = v.borrow_mut();
            let v = v.as_mut().unwrap();
            let items = v.items.clone();
            let _ = v.list.sync(
                &mut g.tree,
                &items,
                |p| p.id,
                fila_virtual,
                sin_cambio,
                VirtualViewport::new(offset, 600.0, 400.0),
            );
        });
        g.frame();
        let cambio = VIRTUAL.with(|v| {
            let v = v.borrow();
            manejo("virtual").virtual_list(&mut g.tree, &v.as_ref().unwrap().list)
        });
        if !cambio {
            break;
        }
        movido = true;
    }
    movido
}

fn v_poner(items: Vec<Prod>) {
    VIRTUAL.with(|v| v.borrow_mut().as_mut().unwrap().items = items);
}

fn v_montadas() -> usize {
    VIRTUAL.with(|v| v.borrow().as_ref().unwrap().list.mounted_range().len())
}

fn v_en_pantalla(g: &Gen, id: i64) -> f32 {
    VIRTUAL.with(|v| {
        let v = v.borrow();
        let v = v.as_ref().unwrap();
        let index = v.items.iter().position(|p| p.id == id).unwrap();
        v.list.offset_for_index(index).unwrap() - g.offset(raiz("virtual"))[1]
    })
}

fn v_guardar(cuantos: i64, alto: fn(i64) -> f32, id: i64, y: f32) -> Vec<u8> {
    let mut a = arrancar(None, None, virtual_inv(productos(1..=cuantos, alto), true));
    vsync(&mut a);
    let destino = VIRTUAL.with(|v| {
        let v = v.borrow();
        let v = v.as_ref().unwrap();
        v.list.offset_for_index((id - 1) as usize).unwrap()
    }) - y;
    mover(&mut a, "virtual", [0.0, destino]);
    vsync(&mut a);
    a.registry.save_bytes().unwrap()
}

#[test]
fn v01_cien_mil_filas_fijas_sin_montarlas() {
    let _l = lock();
    let bytes = v_guardar(100_000, fijo, 54_321, Y154);
    let mut items = productos(1..=20, fijo);
    items.iter_mut().for_each(|p| p.id += 200_000);
    items.extend(productos(1..=100_000, fijo));
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, virtual_inv(items, true));
    assert!(vsync(&mut b));
    assert!(
        cerca(v_en_pantalla(&b, 54_321), Y154),
        "{}",
        v_en_pantalla(&b, 54_321)
    );
    assert!(v_montadas() < 40, "montadas {}", v_montadas());
    assert_eq!(fase("virtual"), ScrollPhase::Applied);
}

#[test]
fn v02_inserciones_y_borrados_antes_del_visible() {
    let _l = lock();
    let bytes = v_guardar(1000, fijo, 154, Y154);
    let mut b = arrancar(
        Some(Carga::Bytes(bytes)),
        None,
        virtual_inv(productos(31..=1000, fijo), true),
    );
    vsync(&mut b);
    assert!(cerca(v_en_pantalla(&b, 154), Y154));
}

#[test]
fn v03_datos_que_llegan_despues() {
    let _l = lock();
    let bytes = v_guardar(1000, fijo, 154, Y154);
    let mut b = arrancar(
        Some(Carga::Bytes(bytes)),
        None,
        virtual_inv(Vec::new(), true),
    );
    vsync(&mut b);
    assert!(manejo("virtual").is_pending());
    v_poner(productos((1..=1000).rev(), fijo));
    vsync(&mut b);
    assert!(cerca(v_en_pantalla(&b, 154), Y154));
}

#[test]
fn v04_alturas_variables_con_estimacion() {
    let _l = lock();
    let bytes = v_guardar(1000, fijo, 154, Y154);
    let mut b = arrancar(
        Some(Carga::Bytes(bytes)),
        None,
        virtual_inv(mil(variable), true),
    );
    vsync(&mut b);
    // La lista ubica con la altura estimada: el ancla cae a la distancia
    // guardada respecto de esa estimación.
    assert!(
        cerca(v_en_pantalla(&b, 154), Y154),
        "{}",
        v_en_pantalla(&b, 154)
    );
}

#[test]
fn v05_fila_ausente_usa_la_posicion() {
    let _l = lock();
    let bytes = v_guardar(1000, fijo, 154, Y154);
    let sin = productos((1..=1000).filter(|id| !(150..=170).contains(id)), fijo);
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, virtual_inv(sin, true));
    vsync(&mut b);
    assert!(
        manejo("virtual").wants_more(),
        "sin el ancla espera más datos"
    );
    let antes = y(&b, "virtual");
    assert!(cerca(antes, 153.0 * 50.0 - Y154));
}

#[test]
fn v06_lista_sin_clave_no_tiene_anclas() {
    let _l = lock();
    let mut a = arrancar(None, None, virtual_inv(mil(fijo), false));
    vsync(&mut a);
    mover(&mut a, "virtual", [0.0, 7000.0]);
    vsync(&mut a);
    let bytes = a.registry.save_bytes().unwrap();
    let mut b = arrancar(
        Some(Carga::Bytes(bytes)),
        None,
        virtual_inv(productos(1..=1100, fijo), false),
    );
    vsync(&mut b);
    assert_eq!(y(&b, "virtual"), 7000.0, "solo la posición");
}

// ============================================ R: Hot Reload en el proceso

#[cfg(debug_assertions)]
mod caliente {
    use super::*;

    const VISTA: &str = r#"Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 900, Text { key: "ta", text: "·" } }
            Row { key: "b", height: 900, Text { key: "tb", text: "·" } }
        }
    }"#;

    fn ir(source: &str) -> String {
        ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
    }

    fn montar() -> (Gen, String) {
        let mut a = arrancar(None, None, formulario);
        let id = ui::hot::last_registered_view_id().unwrap();
        mover_y(&mut a, "formulario", 735.0);
        (a, id)
    }

    #[test]
    fn h01_estilos_colores_y_alturas_conservan_el_scroll() {
        let _l = lock();
        let (mut a, id) = montar();
        for cambio in [
            VISTA.replace(
                r#"Row { key: "a", height: 900"#,
                r##"Row { key: "a", height: 900, background: "#336699""##,
            ),
            VISTA.replace(
                r#"text: "·" } }
            Row { key: "b""#,
                r#"text: "·", font_size: 22 } }
            Row { key: "b""#,
            ),
            VISTA.replace(
                r#"Row { key: "b", height: 900"#,
                r#"Row { key: "b", height: 1200"#,
            ),
        ] {
            ui::hot::apply(&mut a.tree, &id, &ir(&cambio)).expect("aplicable en caliente");
            a.frames(2);
            assert_eq!(y(&a, "formulario"), 735.0);
        }
        // Lo que se guarda después sigue siendo coherente.
        let b = arrancar(Some(guardar(a, Modo::Bytes)), None, formulario);
        assert_eq!(y(&b, "formulario"), 735.0);
    }

    #[test]
    fn h02_contenido_mas_corto_en_caliente_se_acota() {
        let _l = lock();
        let (mut a, id) = montar();
        let corto = VISTA
            .replace(
                r#"Row { key: "a", height: 900"#,
                r#"Row { key: "a", height: 300"#,
            )
            .replace(
                r#"Row { key: "b", height: 900"#,
                r#"Row { key: "b", height: 400"#,
            );
        ui::hot::apply(&mut a.tree, &id, &ir(&corto)).expect("aplicable en caliente");
        a.frames(2);
        assert_eq!(y(&a, "formulario"), 100.0, "700 - 600");
    }

    #[test]
    fn h03_desactivar_la_restauracion_en_caliente_pide_rebuild_o_se_ignora() {
        let _l = lock();
        let (mut a, id) = montar();
        let sin = VISTA.replace(
            r#"direction: "vertical","#,
            r#"direction: "vertical", restore: false,"#,
        );
        let resultado = ui::hot::apply(&mut a.tree, &id, &ir(&sin));
        a.frames(2);
        // La registración del scroll retenido no cambia en caliente.
        assert!(resultado.is_ok() || matches!(resultado, Err(ui::hot::HotError::NeedsRebuild(_))));
        assert_eq!(y(&a, "formulario"), 735.0);
    }
}

// ============================================ J: junto a editores y límites

thread_local! {
    static NOTA: RefCell<Option<(Signal<String>, WidgetId)>> = const { RefCell::new(None) };
}

fn ficha(ui: &mut UiContext<'_>) {
    let nota = Signal::new(String::new());
    let n = nota.clone();
    let id = ui::view!(ui => Scroll { key: "ficha", direction: "vertical", width: 400, height: 600,
        Column { key: "c", width: "100%",
            Row { key: "datos", height: 1500, Text { key: "t", text: "·" } }
            TextField { key: "nota", text: bind(n) }
            Row { key: "pie", height: 900, Text { key: "t2", text: "·" } }
        }
    });
    anotar("ficha", id);
    let column = ui.tree().children(id)[0];
    let campo = ui.tree().children(column)[1];
    NOTA.with(|c| *c.borrow_mut() = Some((nota, campo)));
}

fn nota() -> (Signal<String>, WidgetId) {
    NOTA.with(|c| c.borrow().clone().unwrap())
}

#[test]
fn j01_borrador_y_scroll_vuelven_juntos() {
    use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, ficha);
        let (_, campo) = nota();
        for c in "Borrador sintético".chars() {
            let info = KeyInfo {
                key: EngineKey::Character(c),
                text: Some(c),
                modifiers: KeyModifiers::default(),
            };
            let _ = a.tree.invoke_on_key(campo, &info);
        }
        a.frames(2);
        mover_y(&mut a, "ficha", 1200.0);
        let b = arrancar(Some(guardar(a, modo)), None, ficha);
        assert_eq!(nota().0.get(), "Borrador sintético", "{modo:?}");
        assert_eq!(y(&b, "ficha"), 1200.0, "{modo:?}");
    }
}

#[test]
fn j02_con_poco_presupuesto_el_scroll_cede_primero() {
    let _l = lock();
    let vista = |ui: &mut UiContext<'_>| {
        for n in 0..30 {
            let _ = ui.with_key(format!("l{n:02}"), |ui| {
                pagina_lista(ui, &format!("l{n:02}"), 40)
            });
        }
        ficha(ui);
    };
    let mut a = arrancar(None, None, vista);
    for n in 0..30 {
        mover_y(&mut a, &format!("l{n:02}"), 10.0 + n as f32);
    }
    let (_, campo) = nota();
    let info = engine::keyboard::KeyInfo {
        key: engine::keyboard::EngineKey::Character('x'),
        text: Some('x'),
        modifiers: engine::keyboard::KeyModifiers::default(),
    };
    let _ = a.tree.invoke_on_key(campo, &info);
    a.frames(2);
    let completo = a.registry.save_bytes().unwrap();
    let limitado = restore::Limits::default().total(completo.len() - 200);
    // La captura con presupuesto corto conserva el borrador.
    let snapshot = a.registry.capture_within(&limitado).unwrap();
    let bytes = snapshot.encode(&limitado).unwrap().bytes;
    let c = arrancar(Some(Carga::Bytes(bytes)), None, vista);
    assert_eq!(nota().0.get(), "x", "el editor no cede ante los scrolls");
    let restaurados = (0..30)
        .filter(|n| y(&c, &format!("l{n:02}")) != 0.0)
        .count();
    assert!(restaurados < 30, "algunos scrolls quedan fuera");
}

#[test]
fn j03_sin_restauracion_el_coste_es_nulo() {
    let _l = lock();
    olvidar();
    let mut config = ui::app::config(App::new("QA").root(|ui| {
        let _ = ui::view!(ui => Scroll { key: "s", direction: "vertical", width: 400, height: 600,
            Column { key: "c", Row { key: "r", height: 3000, Text { key: "t", text: "·" } } }
        });
    }));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    // Sin registro no hay hook post-layout ni listener del scroll.
    assert_eq!(tree.post_layout_hook_count(), 0);
    tree.teardown();
}
