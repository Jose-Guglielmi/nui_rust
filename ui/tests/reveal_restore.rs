//! P076: un formulario desplazado vuelve a su sitio aunque tenga editores sin
//! foco fuera de la vista. `App`, `view!`, `Navigator`, scroll, editores y foco
//! reales del motor; cada prueba mira TODOS los frames, no solo el último.
//!
//! El teclado virtual se simula con el inset que publicaría Android. Todos los
//! textos son sintéticos y no hay red: las respuestas se entregan a mano.

#![allow(missing_docs)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Size;
use engine::tree::{WidgetId, WidgetTree};
use ui::UiContext;
use ui::app::App;
use ui::controls::text_area::TextAreaHandle;
use ui::nav::Navigator;
use ui::restore::{self, Config, FocusRestore, Hold, RestorationRegistry, Snapshot};

const VIEWPORT: [f32; 2] = [400.0, 600.0];
const TECLADO: f32 = 300.0;
const LARGO: &str = "uno\ndos\ntres\ncuatro\ncinco\nseis\nsiete\nocho\nnueve\ndiez\nonce\ndoce";

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ modelo

struct Campo {
    texto: Signal<String>,
}

thread_local! {
    static CAMPOS: RefCell<BTreeMap<String, Rc<Campo>>> = RefCell::default();
    static IDS: RefCell<BTreeMap<String, WidgetId>> = RefCell::default();
    static ESPERA: RefCell<Option<Hold>> = const { RefCell::new(None) };
    static AREA: RefCell<Option<TextAreaHandle>> = const { RefCell::new(None) };
}

fn nuevo(nombre: &str, inicial: &str) -> Rc<Campo> {
    let campo = Rc::new(Campo {
        texto: Signal::new(inicial.to_owned()),
    });
    CAMPOS.with(|c| c.borrow_mut().insert(nombre.into(), Rc::clone(&campo)));
    campo
}

fn responder(nombre: &str, texto: &str) {
    let campo = CAMPOS.with(|c| Rc::clone(&c.borrow()[nombre]));
    campo.texto.set(texto.to_owned());
}

fn anotar(nombre: &str, id: WidgetId) {
    IDS.with(|r| r.borrow_mut().insert(nombre.into(), id));
}

fn id(nombre: &str) -> WidgetId {
    IDS.with(|r| *r.borrow().get(nombre).expect("sin anotar"))
}

fn olvidar() {
    CAMPOS.with(|c| c.borrow_mut().clear());
    IDS.with(|r| r.borrow_mut().clear());
    ESPERA.with(|e| drop(e.borrow_mut().take()));
    AREA.with(|a| drop(a.borrow_mut().take()));
}

// --------------------------------------------------------------- generación

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    viewport: [f32; 2],
    /// Posición de `formulario` tras cada frame, si ya existía.
    recorrido: Vec<f32>,
}

impl Gen {
    /// Un frame como `render_frame`.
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
            self.tree
                .run_ime_avoidance_post_layout_for_test(self.viewport);
            if let Some(hook) = self.config.on_post_layout.as_mut() {
                hook(&mut self.tree, self.viewport);
            }
        } else {
            self.tree
                .run_ime_avoidance_post_layout_for_test(self.viewport);
        }
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        let formulario = IDS.with(|r| r.borrow().get("formulario").copied());
        if let Some(id) = formulario.filter(|id| self.tree.contains(*id)) {
            self.recorrido.push(self.tree.scroll_offset(id)[1]);
        }
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    fn y(&self, nombre: &str) -> f32 {
        self.tree.scroll_offset(id(nombre))[1]
    }

    fn mover(&mut self, nombre: &str, y: f32) {
        let _ = self.tree.set_scroll_offset(id(nombre), [0.0, y]);
        self.frames(2);
        assert_eq!(self.y(nombre), y, "precondición de {nombre}");
    }

    fn enfocar(&mut self, nombre: &str) {
        self.tree.set_focus(Some(id(nombre)));
        self.frames(2);
    }

    fn teclado(&mut self, alto: f32) {
        self.tree.set_ime_keyboard_inset_for_test(alto);
        self.frames(3);
    }

    /// Teclea en lo que tenga el foco. Como la entrada de la ventana, cuenta
    /// como interacción del usuario.
    fn escribir(&mut self, texto: &str) {
        let destino = self.tree.focused().expect("nada tiene el foco");
        self.tree.note_user_interaction();
        for c in texto.chars() {
            let info = KeyInfo {
                key: EngineKey::Character(c),
                text: Some(c),
                modifiers: KeyModifiers::default(),
            };
            assert!(self.tree.invoke_on_key(destino, &info));
        }
        self.frames(1);
    }

    /// Borde superior e inferior del widget en la ventana.
    fn borde(&self, nombre: &str) -> [f32; 2] {
        let mut actual = id(nombre);
        let alto = self.tree.layout(actual).unwrap().size.height;
        let mut top = 0.0;
        loop {
            top += self.tree.layout(actual).unwrap().location.y;
            let Some(padre) = self.tree.parent(actual) else {
                break;
            };
            top -= self.tree.scroll_offset(padre)[1];
            actual = padre;
        }
        [top, top + alto]
    }

    /// Seis frames más y ninguna posición distinta de `y` en todo el recorrido.
    #[track_caller]
    fn sin_saltos(&mut self, y: f32) {
        self.frames(6);
        assert!(!self.recorrido.is_empty());
        assert!(
            self.recorrido.iter().all(|v| (v - y).abs() <= 0.5),
            "se esperaba {y} en todos los frames: {:?}",
            self.recorrido
        );
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

#[derive(Debug, Clone, Copy)]
enum Modo {
    /// Recreación con el mismo proceso.
    Memoria,
    /// Muerte del proceso: solo sobreviven los bytes.
    Bytes,
}

const MODOS: [Modo; 2] = [Modo::Memoria, Modo::Bytes];

enum Carga {
    Memoria(Snapshot),
    Bytes(Vec<u8>),
}

fn config() -> Config {
    Config::new("qa013i2").owner("cuenta-1")
}

fn arrancar(carga: Option<Carga>, root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static) -> Gen {
    arrancar_con(config(), carga, None, root)
}

fn arrancar_con(
    config: Config,
    carga: Option<Carga>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let mut g = montar(config, carga, nav, root);
    g.frames(3);
    g
}

/// Monta sin ningún frame: el primer layout queda para la prueba.
fn montar(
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
    olvidar();
    let app = App::new("QA").restoration(registry.clone());
    let app = match nav {
        Some(nav) => app.navigator(nav),
        None => app.root(root),
    };
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    Gen {
        config,
        tree,
        registry,
        viewport: VIEWPORT,
        recorrido: Vec::new(),
    }
}

fn guardar(g: Gen, modo: Modo) -> Carga {
    let carga = match modo {
        Modo::Memoria => Carga::Memoria(g.registry.capture().unwrap()),
        Modo::Bytes => Carga::Bytes(g.registry.save_bytes().unwrap()),
    };
    drop(g);
    carga
}

/// Abre `form`, lo deja en `y` sin foco ni teclado, lo recrea y exige la misma
/// posición en todos los frames, desde el primero.
#[track_caller]
fn va_y_vuelve(form: fn(&mut UiContext<'_>), y: f32) {
    va_y_vuelve_con(form, y, |_| {});
}

#[track_caller]
fn va_y_vuelve_con(form: fn(&mut UiContext<'_>), y: f32, preparar: fn(&mut Gen)) {
    for modo in MODOS {
        let mut a = arrancar(None, form);
        preparar(&mut a);
        a.tree.set_focus(None);
        a.mover("formulario", y);
        let carga = guardar(a, modo);
        let mut b = arrancar(Some(carga), form);
        assert_eq!(b.tree.focused(), None, "{modo:?}");
        b.sin_saltos(y);
    }
}

// ------------------------------------------------------------- formularios

/// Anota la página y, por índice, los hijos de su columna.
fn ubicar(ui: &UiContext<'_>, scroll: WidgetId, hijos: &[(&str, usize)]) {
    anotar("formulario", scroll);
    let columna = ui.tree().children(scroll)[0];
    for (nombre, indice) in hijos {
        anotar(nombre, ui.tree().children(columna)[*indice]);
    }
}

/// Ficha de cliente: dos campos arriba y las notas abajo, fuera de la vista.
fn ficha_con(ui: &mut UiContext<'_>, notas: &str) {
    let nombre = nuevo("nombre", "Gómez");
    let ciudad = nuevo("ciudad", "Rosario");
    let notas = nuevo("notas", notas);
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        Row { key: "a", height: 200, Text { key: "ta", text: "·" } }
        TextField { key: "nombre", text: bind(nombre.texto) }
        Row { key: "b", height: 400, Text { key: "tb", text: "·" } }
        TextField { key: "ciudad", text: bind(ciudad.texto) }
        Row { key: "c", height: 500, Text { key: "tc", text: "·" } }
        TextArea { key: "notas", text: bind(notas.texto), height: 120 }
        Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[("nombre", 1), ("ciudad", 3), ("notas", 5)]);
}

fn ficha(ui: &mut UiContext<'_>) {
    ficha_con(ui, "Llamar antes de las 10.\nPortón verde.");
}

fn ficha_vacia(ui: &mut UiContext<'_>) {
    ficha_con(ui, "");
}

fn ficha_larga(ui: &mut UiContext<'_>) {
    ficha_con(ui, LARGO);
}

// ================================================= R: reproducción (4)

#[test]
fn r01_trescientos_vuelve_a_trescientos() {
    let _l = lock();
    va_y_vuelve(ficha, 300.0);
}

#[test]
fn r02_cualquier_posicion_vuelve_igual() {
    let _l = lock();
    let g = arrancar(None, ficha);
    let max = g.tree.scroll_max(id("formulario"))[1];
    drop(g);
    assert!(max > 1000.0);
    for y in [
        0.0,
        50.0,
        150.0,
        300.0,
        500.0,
        750.0,
        (max / 2.0).round(),
        max,
    ] {
        va_y_vuelve(ficha, y);
    }
}

#[test]
fn r03_abrir_el_formulario_empieza_arriba() {
    let _l = lock();
    for form in [ficha, ficha_vacia, ficha_larga] {
        let mut g = arrancar(None, form);
        g.sin_saltos(0.0);
    }
}

#[test]
fn r04_recrear_varias_veces_no_acumula() {
    let _l = lock();
    let mut a = arrancar(None, ficha_larga);
    a.mover("formulario", 300.0);
    let mut carga = guardar(a, Modo::Bytes);
    for _ in 0..5 {
        let mut b = arrancar(Some(carga), ficha_larga);
        b.sin_saltos(300.0);
        carga = guardar(b, Modo::Bytes);
    }
}

// ================================================= M: aislamiento (11)

#[test]
fn m01_area_vacia() {
    let _l = lock();
    va_y_vuelve(ficha_vacia, 300.0);
}

#[test]
fn m02_area_con_scroll_interno() {
    let _l = lock();
    va_y_vuelve(ficha_larga, 300.0);
}

/// Como [`ficha_larga`], con el control de las notas a mano.
fn ficha_con_control(ui: &mut UiContext<'_>) {
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
            NotasConControl { key: "notas" }
            Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    anotar("formulario", scroll);
}

#[ui::component]
fn NotasConControl(ui: &mut UiContext<'_>) -> WidgetId {
    let area = ui
        .text_area()
        .value(LARGO)
        .restore("notas")
        .mount()
        .expect("ContextStore del área");
    let id = area.id();
    AREA.with(|a| *a.borrow_mut() = Some(area));
    id
}

fn cursor(g: &mut Gen, ancla: usize, cursor: usize) {
    // Cursor y selección como los deja la app: sin foco.
    g.tree.set_focus(None);
    AREA.with(|a| {
        let a = a.borrow();
        let area = a.as_ref().expect("área montada");
        area.set_selection(&mut g.tree, ancla, cursor);
    });
    g.frames(2);
}

#[test]
fn m03_cursor_al_principio_al_final_y_seleccion() {
    let _l = lock();
    va_y_vuelve_con(ficha_con_control, 300.0, |g| cursor(g, 0, 0));
    va_y_vuelve_con(ficha_con_control, 300.0, |g| cursor(g, 60, 60));
    va_y_vuelve_con(ficha_con_control, 300.0, |g| cursor(g, 3, 50));
    va_y_vuelve_con(ficha_con_control, 300.0, |g| cursor(g, 50, 3));
}

fn sin_signal(ui: &mut UiContext<'_>) {
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
        TextArea { key: "notas", text: "literal", height: 120 }
        Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[("notas", 1)]);
}

#[test]
fn m04_area_sin_signal() {
    let _l = lock();
    va_y_vuelve(sin_signal, 300.0);
}

fn sin_restaurar_editor(ui: &mut UiContext<'_>) {
    let notas = nuevo("notas", LARGO);
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
        TextArea { key: "notas", text: bind(notas.texto), height: 120, restore: false }
        Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[("notas", 1)]);
}

#[test]
fn m05_area_sin_restauracion_de_editor() {
    let _l = lock();
    va_y_vuelve(sin_restaurar_editor, 300.0);
}

fn solo_campos(ui: &mut UiContext<'_>) {
    let uno = nuevo("uno", "Gómez");
    let dos = nuevo(
        "dos",
        "Avenida Siempreviva 742, departamento 3, timbre roto",
    );
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        Row { key: "a", height: 1000, Text { key: "ta", text: "·" } }
        TextField { key: "uno", text: bind(uno.texto) }
        TextField { key: "dos", text: bind(dos.texto) }
        Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[("uno", 1), ("dos", 2)]);
}

#[test]
fn m06_solo_text_field() {
    let _l = lock();
    va_y_vuelve(solo_campos, 300.0);
}

fn varias_areas(ui: &mut UiContext<'_>) {
    let uno = nuevo("uno", "primera");
    let dos = nuevo("dos", LARGO);
    let tres = nuevo("tres", "");
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        TextArea { key: "uno", text: bind(uno.texto), height: 120 }
        Row { key: "a", height: 900, Text { key: "ta", text: "·" } }
        TextArea { key: "dos", text: bind(dos.texto), height: 120 }
        Row { key: "b", height: 900, Text { key: "tb", text: "·" } }
        TextArea { key: "tres", text: bind(tres.texto), height: 120 }
        }
    });
    ubicar(ui, scroll, &[("uno", 0), ("dos", 2), ("tres", 4)]);
}

#[test]
fn m07_varias_areas() {
    let _l = lock();
    for y in [0.0, 300.0, 700.0] {
        va_y_vuelve(varias_areas, y);
    }
}

fn scroll_sin_restaurar(ui: &mut UiContext<'_>) {
    let notas = nuevo("notas", LARGO);
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600, restore: false,
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
            TextArea { key: "notas", text: bind(notas.texto), height: 120 }
            Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    anotar("formulario", scroll);
}

#[test]
fn m08_sin_restauracion_de_scroll_empieza_arriba() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, scroll_sin_restaurar);
        a.mover("formulario", 300.0);
        let mut b = arrancar(Some(guardar(a, modo)), scroll_sin_restaurar);
        b.sin_saltos(0.0);
    }
}

#[test]
fn m09_sin_restauracion_de_foco() {
    let _l = lock();
    for modo in MODOS {
        let sin_foco = || config().focus(FocusRestore::Off);
        let mut a = arrancar_con(sin_foco(), None, None, ficha_larga);
        a.enfocar("notas");
        a.mover("formulario", 300.0);
        let carga = guardar(a, modo);
        let mut b = arrancar_con(sin_foco(), Some(carga), None, ficha_larga);
        assert_eq!(b.tree.focused(), None);
        b.sin_saltos(300.0);
    }
}

fn sin_editores(ui: &mut UiContext<'_>) {
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
        Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[]);
}

#[test]
fn m10_sin_editores() {
    let _l = lock();
    va_y_vuelve(sin_editores, 300.0);
}

/// Notas con alto automático: el contenido decide la altura del formulario.
fn alto_automatico(ui: &mut UiContext<'_>) {
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: "100%", height: "100%",
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
            Notas { key: "notas" }
            Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    anotar("formulario", scroll);
}

#[ui::component]
fn Notas(ui: &mut UiContext<'_>) -> WidgetId {
    ui.text_area()
        .value("palabras que cambian de renglón ".repeat(6))
        .restore("notas")
        .fill_width()
        .auto_height()
        .mount()
        .expect("ContextStore del área")
        .id()
}

#[test]
fn m11_alto_automatico() {
    let _l = lock();
    va_y_vuelve(alto_automatico, 300.0);
}

// ================================================= F: con foco (6)

#[test]
fn f01_foco_a_la_vista_sin_teclado_conserva_la_posicion() {
    let _l = lock();
    for (nombre, y) in [("notas", 1000.0), ("ciudad", 300.0)] {
        for modo in MODOS {
            let mut a = arrancar(None, ficha_larga);
            a.enfocar(nombre);
            a.mover("formulario", y);
            let mut b = arrancar(Some(guardar(a, modo)), ficha_larga);
            assert_eq!(b.tree.focused(), Some(id(nombre)));
            b.sin_saltos(y);
        }
    }
}

/// Regla 2 de 013-I: el foco restaurado sin teclado no mueve el scroll, aunque
/// el editor quede fuera de la vista.
#[test]
fn f02_foco_fuera_de_la_vista_sin_teclado_conserva_la_posicion() {
    let _l = lock();
    // Por debajo y por encima de lo visible.
    for (nombre, y) in [
        ("notas", 0.0),
        ("ciudad", 0.0),
        ("nombre", 500.0),
        ("notas", 1500.0),
    ] {
        for modo in MODOS {
            let mut a = arrancar(None, ficha_larga);
            a.enfocar(nombre);
            a.mover("formulario", y);
            let mut b = arrancar(Some(guardar(a, modo)), ficha_larga);
            assert_eq!(b.tree.focused(), Some(id(nombre)), "{nombre} {modo:?}");
            b.sin_saltos(y);
        }
    }
}

#[test]
fn f03_escribir_tras_restaurar_lleva_al_cursor() {
    let _l = lock();
    for nombre in ["notas", "ciudad"] {
        let mut a = arrancar(None, ficha_larga);
        a.enfocar(nombre);
        a.mover("formulario", 0.0);
        let mut b = arrancar(Some(guardar(a, Modo::Bytes)), ficha_larga);
        b.escribir("z");
        b.frames(2);
        let [arriba, abajo] = b.borde(nombre);
        assert!(arriba < 600.0 && abajo > 0.0, "{nombre}: {arriba}..{abajo}");
    }
}

#[test]
fn f04_el_teclado_no_tapa_el_editor_restaurado() {
    let _l = lock();
    for nombre in ["notas", "ciudad"] {
        let mut a = arrancar(None, ficha_larga);
        a.enfocar(nombre);
        a.teclado(TECLADO);
        let y = a.y("formulario");
        let mut b = arrancar(Some(guardar(a, Modo::Memoria)), ficha_larga);
        b.teclado(TECLADO);
        let [arriba, _] = b.borde(nombre);
        assert!(arriba < 600.0 - TECLADO, "{nombre}: {arriba}");
        assert!(
            (b.y("formulario") - y).abs() <= 1.0,
            "{} {y}",
            b.y("formulario")
        );
    }
}

#[test]
fn f05_enfocar_desde_la_app_lleva_al_editor() {
    let _l = lock();
    let mut a = arrancar(None, ficha_larga);
    a.enfocar("notas");
    let [arriba, abajo] = a.borde("notas");
    assert!(arriba < 600.0 && abajo > 0.0, "{arriba}..{abajo}");
}

#[test]
fn f06_cerrar_el_teclado_y_recrear() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, ficha_larga);
        a.enfocar("ciudad");
        a.teclado(TECLADO);
        a.teclado(0.0);
        a.mover("formulario", 300.0);
        let mut b = arrancar(Some(guardar(a, modo)), ficha_larga);
        b.sin_saltos(300.0);
        assert_eq!(b.tree.ime_active(), None);
    }
}

// ================================================= A: respuestas (8)

#[test]
fn a01_respuesta_tardia_para_un_area_de_abajo() {
    let _l = lock();
    let mut g = arrancar(None, ficha_vacia);
    g.mover("formulario", 300.0);
    g.recorrido.clear();
    responder("notas", LARGO);
    g.sin_saltos(300.0);
}

#[test]
fn a02_varias_respuestas_y_reintento() {
    let _l = lock();
    let mut g = arrancar(None, varias_areas);
    g.mover("formulario", 300.0);
    g.recorrido.clear();
    for vuelta in 0..3 {
        for nombre in ["tres", "uno", "dos"] {
            responder(nombre, &format!("{LARGO}\nvuelta {vuelta}"));
            g.frame();
        }
    }
    g.sin_saltos(300.0);
}

#[test]
fn a03_mientras_se_escribe_en_otro_campo() {
    let _l = lock();
    let mut g = arrancar(None, ficha_vacia);
    g.enfocar("nombre");
    g.mover("formulario", 100.0);
    g.recorrido.clear();
    g.escribir("z");
    responder("notas", LARGO);
    g.escribir("y");
    g.sin_saltos(100.0);
    assert_eq!(g.tree.focused(), Some(id("nombre")));
}

#[test]
fn a04_con_teclado_abierto_en_otro_campo() {
    let _l = lock();
    let mut g = arrancar(None, ficha_vacia);
    g.enfocar("ciudad");
    g.teclado(TECLADO);
    let y = g.y("formulario");
    g.recorrido.clear();
    responder("notas", LARGO);
    g.sin_saltos(y);
}

#[test]
fn a05_durante_un_scroll_manual() {
    let _l = lock();
    let mut g = arrancar(None, ficha_vacia);
    for paso in 1..=8_u8 {
        let y = f32::from(paso) * 40.0;
        let _ = g.tree.set_scroll_offset(id("formulario"), [0.0, y]);
        responder("notas", &format!("{LARGO}{paso}"));
        g.frame();
        assert_eq!(g.y("formulario"), y, "paso {paso}");
    }
}

#[test]
fn a06_restauracion_con_datos_que_llegan_despues() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, ficha_larga);
        a.mover("formulario", 300.0);
        let mut b = arrancar(Some(guardar(a, modo)), |ui| {
            let espera = restore::hold(ui);
            ESPERA.with(|e| *e.borrow_mut() = Some(espera));
            ficha_vacia(ui);
        });
        responder("notas", "texto nuevo del servidor\ncon dos renglones");
        b.frames(2);
        let espera = ESPERA.with(|e| e.borrow_mut().take()).expect("espera");
        espera.release();
        b.frames(4);
        b.recorrido.clear();
        b.sin_saltos(300.0);
    }
}

#[test]
fn a07_crecer_por_debajo_es_geometria_no_cursor() {
    let _l = lock();
    // Las notas se reparten en más renglones DEBAJO de lo visible.
    let mut g = arrancar(None, alto_automatico);
    g.mover("formulario", 300.0);
    let max = g.tree.scroll_max(id("formulario"))[1];
    g.recorrido.clear();
    g.viewport = [150.0, 600.0];
    g.sin_saltos(300.0);
    assert!(g.tree.scroll_max(id("formulario"))[1] > max, "creció");
}

#[test]
fn a08_el_editor_con_foco_que_recibe_texto_si_se_muestra() {
    let _l = lock();
    let mut g = arrancar(None, ficha_vacia);
    g.enfocar("notas");
    responder("notas", LARGO);
    g.frames(3);
    let [arriba, abajo] = g.borde("notas");
    assert!(arriba < 600.0 && abajo > 0.0, "{arriba}..{abajo}");
}

// ================================================= N: navegación (4)

fn navegacion() -> Navigator {
    let nav = Navigator::new();
    nav.route("ficha", |ui, params| {
        ficha_larga(ui);
        anotar(&format!("ficha{params}"), id("formulario"));
        let campo = CAMPOS.with(|c| Rc::clone(&c.borrow()["notas"]));
        CAMPOS.with(|c| c.borrow_mut().insert(format!("notas{params}"), campo));
    });
    nav.restore_with("ficha", |p| (p.len() <= 2).then(|| p.to_owned()));
    nav.start("ficha");
    nav.without_transition();
    nav
}

#[test]
fn n01_una_pagina_cubierta_no_mueve_nada() {
    let _l = lock();
    let nav = navegacion();
    let mut g = arrancar_con(config(), None, Some(nav.clone()), |_| {});
    g.mover("ficha", 300.0);
    nav.push_with("ficha", "2");
    g.frames(3);
    g.mover("ficha2", 450.0);
    responder("notas", "respuesta para la de abajo");
    responder("notas2", "respuesta para la de arriba");
    g.frames(4);
    assert_eq!(g.y("ficha2"), 450.0);
    // Cubierta no tiene layout; al volver recupera la suya en el primer frame.
    assert!(nav.pop());
    for _ in 0..4 {
        g.frame();
        assert_eq!(g.y("ficha"), 300.0);
    }
}

#[test]
fn n02_volver_a_una_pagina_restaurada() {
    let _l = lock();
    for modo in MODOS {
        let nav = navegacion();
        let mut a = arrancar_con(config(), None, Some(nav.clone()), |_| {});
        a.mover("ficha", 300.0);
        nav.push_with("ficha", "2");
        a.frames(3);
        a.mover("ficha2", 450.0);
        let carga = guardar(a, modo);
        let nav = navegacion();
        let mut b = arrancar_con(config(), Some(carga), Some(nav.clone()), |_| {});
        b.sin_saltos(450.0);
        assert!(nav.pop());
        b.recorrido.clear();
        for _ in 0..6 {
            b.frame();
            assert_eq!(b.y("ficha"), 300.0, "{modo:?}");
        }
    }
}

#[test]
fn n03_rutas_repetidas_conservan_cada_una_la_suya() {
    let _l = lock();
    let nav = navegacion();
    let mut a = arrancar_con(config(), None, Some(nav.clone()), |_| {});
    a.mover("ficha", 120.0);
    for (params, y) in [("7", 300.0), ("8", 640.0)] {
        nav.push_with("ficha", params);
        a.frames(3);
        a.mover(&format!("ficha{params}"), y);
    }
    let carga = guardar(a, Modo::Bytes);
    let nav = navegacion();
    let mut b = arrancar_con(config(), Some(carga), Some(nav.clone()), |_| {});
    b.sin_saltos(640.0);
    for (nombre, y) in [("ficha7", 300.0), ("ficha", 120.0)] {
        assert!(nav.pop());
        b.frames(4);
        assert_eq!(b.y(nombre), y, "{nombre}");
    }
}

#[test]
fn n04_respuesta_despues_de_desmontar() {
    let _l = lock();
    let nav = navegacion();
    let mut g = arrancar_con(config(), None, Some(nav.clone()), |_| {});
    g.mover("ficha", 300.0);
    nav.push_with("ficha", "2");
    g.frames(3);
    assert!(nav.pop());
    g.frames(3);
    responder("notas2", "llegó tarde");
    for _ in 0..4 {
        g.frame();
        assert_eq!(g.y("ficha"), 300.0);
    }
}

// ================================================= S: anidados y dueño (3)

fn anidado(ui: &mut UiContext<'_>) {
    let notas = nuevo("notas", LARGO);
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 400, Text { key: "ta", text: "·" } }
            Scroll { key: "medio", direction: "vertical", width: 380, height: 300,
                Column { key: "cm", width: "100%",
                    Row { key: "b", height: 250, Text { key: "tb", text: "·" } }
                    Scroll { key: "dentro", direction: "vertical", width: 360, height: 200,
                        Column { key: "cd", width: "100%",
                            Row { key: "c", height: 500, Text { key: "tc", text: "·" } }
                            TextArea { key: "notas", text: bind(notas.texto), height: 120 }
                            Row { key: "e", height: 500, Text { key: "te", text: "·" } }
                        }
                    }
                    Row { key: "f", height: 500, Text { key: "tf", text: "·" } }
                }
            }
            Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    anotar("formulario", scroll);
    let tree = ui.tree();
    let medio = tree.children(tree.children(scroll)[0])[1];
    let dentro = tree.children(tree.children(medio)[0])[1];
    anotar("medio", medio);
    anotar("dentro", dentro);
}

#[test]
fn s01_tres_scrolls_anidados_vuelven_los_tres() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, anidado);
        a.mover("dentro", 60.0);
        a.mover("medio", 110.0);
        a.mover("formulario", 220.0);
        let mut b = arrancar(Some(guardar(a, modo)), anidado);
        for _ in 0..6 {
            let ahora = ["formulario", "medio", "dentro"].map(|n| b.y(n));
            assert_eq!(ahora, [220.0, 110.0, 60.0], "{modo:?}");
            b.frame();
        }
    }
}

#[test]
fn s02_cambio_de_cuenta_empieza_arriba() {
    let _l = lock();
    let mut a = arrancar(None, ficha_larga);
    a.mover("formulario", 300.0);
    let carga = guardar(a, Modo::Bytes);
    let otra = Config::new("qa013i2").owner("cuenta-2");
    let registry = RestorationRegistry::new(otra.clone());
    let Carga::Bytes(bytes) = carga else {
        unreachable!()
    };
    assert!(registry.load_bytes(&bytes).is_err(), "bytes de otra cuenta");
    let mut b = arrancar_con(otra, None, None, ficha_larga);
    b.sin_saltos(0.0);
}

/// Página y notas al ancho de la ventana: otro tamaño reparte el texto.
fn a_pantalla(ui: &mut UiContext<'_>) {
    let notas = nuevo("notas", &"palabras que cambian de renglón ".repeat(6));
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: "100%", height: "100%",
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
            TextArea { key: "notas", text: bind(notas.texto), width: "100%", height: 120 }
            Row { key: "d", height: 900, Text { key: "td", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[("notas", 1)]);
}

#[test]
fn s03_otro_tamano_de_ventana_no_persigue_el_cursor() {
    let _l = lock();
    for form in [a_pantalla, alto_automatico] {
        let mut g = arrancar(None, form);
        g.mover("formulario", 300.0);
        for viewport in [[400.0, 500.0], [700.0, 300.0], [250.0, 600.0]] {
            g.viewport = viewport;
            g.recorrido.clear();
            g.sin_saltos(300.0);
        }
    }
}

// ================================================= V: ventana (12)
//
// Al recrear, Android puede informar los márgenes del sistema en dos tandas: el
// primer layout sale con otro alto y el siguiente, con el definitivo.

/// Alto de más mientras falta el margen de la barra de navegación.
const SIN_BARRA: [f32; 2] = [400.0, 648.0];
/// Otro ancho: la posición se aplica en proporción.
const GIRADA: [f32; 2] = [600.0, 400.0];

/// Como [`a_pantalla`], sin ningún editor.
fn sin_editor(ui: &mut UiContext<'_>) {
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: "100%", height: "100%",
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 2200, Text { key: "ta", text: "·" } }
        }
    });
    ubicar(ui, scroll, &[("fila", 0)]);
}

/// Recrea `form`, guardado en `y`, con un primer frame en la ventana `primera`.
fn recrear_en(form: fn(&mut UiContext<'_>), y: f32, modo: Modo, primera: [f32; 2]) -> Gen {
    let mut a = arrancar(None, form);
    a.mover("formulario", y);
    let mut b = montar(config(), Some(guardar(a, modo)), None, form);
    b.viewport = primera;
    b.frame();
    b
}

#[test]
fn v01_margenes_que_llegan_tarde_no_mueven_la_pagina() {
    let _l = lock();
    for form in [sin_editor, a_pantalla] {
        for modo in MODOS {
            for frames in [0, 1, 5] {
                let mut b = recrear_en(form, 300.0, modo, SIN_BARRA);
                b.frames(frames);
                b.viewport = VIEWPORT;
                b.sin_saltos(300.0);
            }
        }
    }
}

#[test]
fn v02_margenes_en_dos_tandas() {
    let _l = lock();
    let mut b = recrear_en(a_pantalla, 300.0, Modo::Memoria, [400.0, 700.0]);
    b.sin_saltos(300.0);
    b.viewport = SIN_BARRA;
    b.sin_saltos(300.0);
    b.viewport = VIEWPORT;
    b.sin_saltos(300.0);
}

#[test]
fn v03_toda_posicion_vuelve_igual() {
    let _l = lock();
    let max = {
        let g = arrancar(None, sin_editor);
        g.tree.scroll_max(id("formulario"))[1]
    };
    for y in [0.0, 1.0, 50.0, 777.0, max - 1.0, max] {
        let mut b = recrear_en(sin_editor, y, Modo::Bytes, SIN_BARRA);
        // Con 48 px más a la vista el final queda antes.
        assert_eq!(b.recorrido, [y.min(max - 48.0)]);
        b.viewport = VIEWPORT;
        b.recorrido.clear();
        b.sin_saltos(y);
    }
}

#[test]
fn v04_otro_tamano_definitivo_conserva_la_proporcion() {
    let _l = lock();
    let mut b = recrear_en(sin_editor, 800.0, Modo::Bytes, GIRADA);
    b.sin_saltos(800.0 / 1600.0 * 1800.0);
}

#[test]
fn v05_el_scroll_del_usuario_manda() {
    let _l = lock();
    for y in [0.0, 310.0, 900.0] {
        let mut b = recrear_en(sin_editor, 300.0, Modo::Memoria, SIN_BARRA);
        b.mover("formulario", y);
        b.viewport = VIEWPORT;
        b.recorrido.clear();
        b.sin_saltos(y);
    }
}

#[test]
fn v06_tras_una_interaccion_ya_no_se_corrige() {
    let _l = lock();
    let mut b = recrear_en(sin_editor, 300.0, Modo::Memoria, GIRADA);
    let y = b.y("formulario");
    b.tree.note_user_interaction();
    b.viewport = VIEWPORT;
    b.recorrido.clear();
    b.sin_saltos(y);
}

#[test]
fn v07_se_corrige_una_sola_vez() {
    let _l = lock();
    let mut b = recrear_en(sin_editor, 300.0, Modo::Memoria, GIRADA);
    assert_eq!(b.y("formulario"), 300.0 / 1600.0 * 1800.0);
    b.viewport = VIEWPORT;
    b.frames(2);
    assert_eq!(b.y("formulario"), 300.0);
    b.mover("formulario", 500.0);
    for viewport in [SIN_BARRA, VIEWPORT, GIRADA, VIEWPORT] {
        b.viewport = viewport;
        b.recorrido.clear();
        b.sin_saltos(500.0);
    }
}

#[test]
fn v08_otra_recreacion_antes_de_los_margenes() {
    let _l = lock();
    for modo in MODOS {
        for primera in [SIN_BARRA, GIRADA] {
            // Al final del recorrido: con cualquiera de las dos hay que acotar.
            let mut b = recrear_en(sin_editor, 1600.0, modo, primera);
            for _ in 0..3 {
                let carga = guardar(b, modo);
                b = montar(config(), Some(carga), None, sin_editor);
                b.viewport = primera;
                b.frame();
            }
            b.viewport = VIEWPORT;
            b.recorrido.clear();
            b.sin_saltos(1600.0);
        }
    }
}

#[test]
fn v09_pagina_que_se_cubre_antes_de_los_margenes() {
    let _l = lock();
    let mut b = recrear_en(sin_editor, 300.0, Modo::Memoria, SIN_BARRA);
    let pagina = id("formulario");
    let visible = b.tree.style(pagina).clone();
    let mut oculta = visible.clone();
    oculta.display = engine::taffy::Display::None;
    b.tree.set_style(pagina, oculta);
    b.frames(2);
    b.viewport = VIEWPORT;
    b.frames(2);
    b.tree.set_style(pagina, visible);
    b.recorrido.clear();
    b.sin_saltos(300.0);
}

#[test]
fn v10_margenes_y_datos_en_cualquier_orden() {
    let _l = lock();
    // Al recrear faltan datos: la fila mide 900 hasta que llegan.
    let alto = |g: &mut Gen, px: f32| {
        let fila = id("fila");
        let mut estilo = g.tree.style(fila).clone();
        estilo.size.height = engine::taffy::prelude::length(px);
        g.tree.set_style(fila, estilo);
    };
    for datos_antes in [true, false] {
        let mut a = arrancar(None, sin_editor);
        a.mover("formulario", 800.0);
        let mut b = montar(config(), Some(guardar(a, Modo::Bytes)), None, sin_editor);
        alto(&mut b, 900.0);
        b.viewport = SIN_BARRA;
        b.frame();
        if datos_antes {
            alto(&mut b, 2200.0);
        }
        b.viewport = VIEWPORT;
        b.frames(2);
        alto(&mut b, 2200.0);
        b.recorrido.clear();
        b.sin_saltos(800.0);
    }
}

#[test]
fn v11_solo_otro_alto_no_mueve_lo_que_se_veia() {
    let _l = lock();
    // Pantalla dividida, por ejemplo: el contenido no se reparte de otra forma.
    for modo in MODOS {
        for alto in [300.0, 450.0, 900.0] {
            let mut b = recrear_en(sin_editor, 300.0, modo, [400.0, alto]);
            b.sin_saltos(300.0);
        }
    }
}

#[test]
fn v12_otro_alto_con_otro_contenido_conserva_la_proporcion() {
    let _l = lock();
    let mut a = arrancar(None, sin_editor);
    a.mover("formulario", 800.0);
    let mut b = montar(config(), Some(guardar(a, Modo::Bytes)), None, sin_editor);
    let fila = id("fila");
    let mut estilo = b.tree.style(fila).clone();
    estilo.size.height = engine::taffy::prelude::length(3000.0);
    b.tree.set_style(fila, estilo);
    b.viewport = [400.0, 1000.0];
    b.sin_saltos(800.0 / 1600.0 * 2000.0);
}

// ================================================= H: hot reload (4)

#[cfg(debug_assertions)]
mod hot {
    use super::*;

    fn aplicar(g: &mut Gen, vista: &str, ir: &str) {
        let ir = ui_view::encode(&ui_view::parse_view(ir.parse().unwrap()).unwrap());
        ui::hot::apply(&mut g.tree, vista, &ir).unwrap();
    }

    fn vista(estilo: &str) -> String {
        format!(
            r##"Scroll {{ key: "formulario", direction: "vertical", width: 400, height: 600,
                Column {{ key: "campos", width: "100%",
                    Row {{ key: "a", height: 1200, Text {{ key: "ta", text: "·" }} }}
                    TextArea {{ key: "notas", text: bind(notas.texto), height: 120, {estilo} }}
                    TextField {{ key: "ciudad", text: bind(ciudad.texto), {estilo} }}
                    Row {{ key: "d", height: 900, Text {{ key: "td", text: "·" }} }}
                }}
            }}"##
        )
    }

    fn montado(y: f32) -> (Gen, String) {
        let mut g = arrancar(None, |ui| {
            let notas = nuevo("notas", LARGO);
            let ciudad = nuevo("ciudad", "Rosario");
            let scroll = ui::view!(ui => Scroll {
                key: "formulario", direction: "vertical", width: 400, height: 600,
                Column { key: "campos", width: "100%",
                Row { key: "a", height: 1200, Text { key: "ta", text: "·" } }
                TextArea { key: "notas", text: bind(notas.texto), height: 120, font_size: 16 }
                TextField { key: "ciudad", text: bind(ciudad.texto), font_size: 16 }
                Row { key: "d", height: 900, Text { key: "td", text: "·" } }
                }
            });
            ubicar(ui, scroll, &[("notas", 1), ("ciudad", 2)]);
        });
        g.mover("formulario", y);
        g.recorrido.clear();
        (g, ui::hot::last_registered_view_id().expect("vista"))
    }

    #[test]
    fn h01_cambiar_color_padding_y_letra() {
        let _l = lock();
        let (mut g, id_vista) = montado(300.0);
        for estilo in [
            r##"font_size: 16, background: "#223344""##,
            r##"font_size: 16, background: "#223344", padding: 14"##,
            r##"font_size: 26, background: "#223344", padding: 14"##,
            "font_size: 16",
        ] {
            aplicar(&mut g, &id_vista, &vista(estilo));
            g.sin_saltos(300.0);
        }
    }

    #[test]
    fn h02_texto_nuevo_despues_de_recargar() {
        let _l = lock();
        let (mut g, id_vista) = montado(300.0);
        aplicar(&mut g, &id_vista, &vista("font_size: 22"));
        responder("notas", "otro texto\nmás");
        g.sin_saltos(300.0);
    }

    #[test]
    fn h03_con_foco_la_recarga_mantiene_el_cursor_a_la_vista() {
        let _l = lock();
        let (mut g, id_vista) = montado(300.0);
        g.enfocar("notas");
        aplicar(&mut g, &id_vista, &vista("font_size: 30"));
        g.frames(3);
        let [arriba, abajo] = g.borde("notas");
        assert!(arriba < 600.0 && abajo > 0.0, "{arriba}..{abajo}");
        assert_eq!(g.tree.focused(), Some(id("notas")));
    }

    #[test]
    fn h04_reconstruccion_completa() {
        let _l = lock();
        // Un rebuild vuelve a montar todo con la foto del estado anterior.
        for _ in 0..3 {
            va_y_vuelve(ficha_larga, 300.0);
        }
    }
}
