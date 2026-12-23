//! 013-I: foco y teclado entre generaciones y procesos, con `App`, `view!`,
//! `Navigator`, `Hold`, scroll y teclado reales del motor.
//!
//! El teclado virtual se simula con el inset que publicaría Android
//! (`set_ime_keyboard_inset_for_test`) y la evitación post-layout se ejecuta
//! como en `render_frame`. La muerte del proceso se prueba con un proceso hijo
//! real. Todos los textos son sintéticos.

#![allow(missing_docs)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::{FrameInfo, ImeEvent};
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Size;
use engine::tree::{FocusOrigin, WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, FocusPhase, FocusRestore, Hold, LoadError, RestorationRegistry};
use ui::{TextEditSnapshot, UiContext};

const SECRETO: &str = "QA013I_SECRETO_ÑÁ🔑";
const TECLADO: f32 = 300.0;
const VIEWPORT: [f32; 2] = [400.0, 600.0];

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ modelo

struct Campo {
    texto: Signal<String>,
    cambios: Cell<u32>,
    envios: Cell<u32>,
    sonda: RefCell<Option<TextEditSnapshot>>,
    mirando: Cell<bool>,
}

impl Campo {
    fn cambio(&self) {
        self.cambios.set(self.cambios.get() + 1);
    }

    fn envio(&self) {
        self.envios.set(self.envios.get() + 1);
    }

    fn sonda(&self, snapshot: &TextEditSnapshot) -> bool {
        if !self.mirando.get() {
            return false;
        }
        *self.sonda.borrow_mut() = Some(snapshot.clone());
        true
    }
}

/// Editores montados por nombre, con su widget cuando ya se conoce.
type Campos = BTreeMap<String, (Rc<Campo>, Option<WidgetId>)>;

thread_local! {
    static CAMPOS: RefCell<Campos> = RefCell::default();
    static ESPERA: RefCell<Option<Hold>> = const { RefCell::new(None) };
    static RAICES: RefCell<BTreeMap<String, WidgetId>> = RefCell::default();
}

fn nuevo(nombre: &str, inicial: &str) -> Rc<Campo> {
    let campo = Rc::new(Campo {
        texto: Signal::new(inicial.to_string()),
        cambios: Cell::new(0),
        envios: Cell::new(0),
        sonda: RefCell::new(None),
        mirando: Cell::new(false),
    });
    CAMPOS.with(|c| {
        c.borrow_mut()
            .insert(nombre.into(), (Rc::clone(&campo), None))
    });
    campo
}

fn ubicar(nombre: &str, id: WidgetId) {
    CAMPOS.with(|c| c.borrow_mut().get_mut(nombre).unwrap().1 = Some(id));
}

fn campo(nombre: &str) -> (Rc<Campo>, WidgetId) {
    CAMPOS.with(|c| {
        let campos = c.borrow();
        let (campo, id) = campos
            .get(nombre)
            .unwrap_or_else(|| panic!("no se montó {nombre}; hay {:?}", campos.keys()));
        (Rc::clone(campo), id.expect("editor sin ubicar"))
    })
}

fn id(nombre: &str) -> WidgetId {
    campo(nombre).1
}

fn montado(nombre: &str) -> bool {
    CAMPOS.with(|c| c.borrow().contains_key(nombre))
}

fn olvidar() {
    CAMPOS.with(|c| c.borrow_mut().clear());
    RAICES.with(|r| r.borrow_mut().clear());
    ESPERA.with(|e| drop(e.borrow_mut().take()));
}

fn anotar(nombre: &str, id: WidgetId) {
    RAICES.with(|r| r.borrow_mut().insert(nombre.into(), id));
}

fn raiz(nombre: &str) -> WidgetId {
    RAICES.with(|r| *r.borrow().get(nombre).expect("raíz sin anotar"))
}

// --------------------------------------------------------------- generación

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
}

impl Gen {
    /// Un frame como `render_frame`: `on_frame`, layout, hooks y evitación
    /// del teclado.
    fn frame(&mut self) {
        let _ = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        let size = Size {
            width: VIEWPORT[0],
            height: VIEWPORT[1],
        };
        if self.tree.needs_layout(size)
            && let Some(root) = self.tree.root()
            && self.tree.compute_layout(root, size)
        {
            let _ = self.tree.run_post_layout_hooks();
            self.tree.run_ime_avoidance_post_layout_for_test(VIEWPORT);
            if let Some(hook) = self.config.on_post_layout.as_mut() {
                hook(&mut self.tree, VIEWPORT);
            }
        } else {
            self.tree.run_ime_avoidance_post_layout_for_test(VIEWPORT);
        }
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    /// El teclado aparece (o desaparece con `0`) como lo publica Android.
    fn teclado(&mut self, alto: f32) {
        self.tree.set_ime_keyboard_inset_for_test(alto);
        self.frames(2);
    }

    fn enfocar(&mut self, nombre: &str) {
        self.tree.set_focus(Some(id(nombre)));
        self.frames(1);
    }

    fn bytes(&self) -> Vec<u8> {
        self.registry.save_bytes().unwrap()
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

fn config() -> Config {
    Config::new("qa013i").owner("cuenta-1")
}

fn arrancar(
    bytes: Option<&[u8]>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    arrancar_con(config(), bytes, nav, root)
}

fn arrancar_con(
    config: Config,
    bytes: Option<&[u8]>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let registry = RestorationRegistry::new(config);
    if let Some(bytes) = bytes {
        registry.load_bytes(bytes).unwrap();
    }
    iniciar(Some(registry), nav, root)
}

fn iniciar(
    registry: Option<RestorationRegistry>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    olvidar();
    let mut app = App::new("QA");
    let registry = match registry {
        Some(registry) => {
            app = app.restoration(registry.clone());
            registry
        }
        None => RestorationRegistry::new(config()),
    };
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

// ------------------------------------------------------------------ teclado

fn tecla(g: &mut Gen, destino: WidgetId, key: EngineKey, shift: bool, text: Option<char>) {
    let info = KeyInfo {
        key,
        text,
        modifiers: KeyModifiers {
            shift,
            ..KeyModifiers::default()
        },
    };
    assert!(
        g.tree.invoke_on_key(destino, &info),
        "tecla {key:?} no consumida"
    );
}

fn escribir(g: &mut Gen, nombre: &str, texto: &str) {
    let destino = id(nombre);
    for c in texto.chars() {
        tecla(g, destino, EngineKey::Character(c), false, Some(c));
    }
    g.frames(1);
}

/// Escribe en lo que tenga el foco, como haría el teclado.
fn teclear(g: &mut Gen, texto: &str) {
    let destino = g.tree.focused().expect("nada tiene el foco");
    for c in texto.chars() {
        tecla(g, destino, EngineKey::Character(c), false, Some(c));
    }
    g.frames(1);
}

fn seleccionar(g: &mut Gen, nombre: &str, n: usize) {
    for _ in 0..n {
        tecla(g, id(nombre), EngineKey::ArrowLeft, true, None);
    }
    g.frames(1);
}

fn sonda(g: &mut Gen, nombre: &str) -> TextEditSnapshot {
    let (campo, widget) = campo(nombre);
    campo.sonda.take();
    campo.mirando.set(true);
    let info = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    let _ = g.tree.invoke_on_key(widget, &info);
    campo.mirando.set(false);
    campo.sonda.take().expect("on_enter no llegó")
}

fn snap(text: &str, caret: usize, selection: Option<(usize, usize)>) -> TextEditSnapshot {
    TextEditSnapshot {
        text: text.into(),
        caret,
        selection,
    }
}

// ------------------------------------------------------------ formularios

/// Monta un editor con nombre literal (la `key` de `view!` lo exige).
macro_rules! montar {
    ($ui:expr, campo $key:tt $($extra:tt)*) => {{
        let m = nuevo($key, "");
        let id = ui::view!($ui => TextField {
            key: $key, text: bind(m.texto),
            on_enter: action(m.sonda), on_change: action(m.cambio), on_submit: action(m.envio)
            $($extra)*
        });
        ubicar($key, id);
        id
    }};
    ($ui:expr, area $key:tt $($extra:tt)*) => {{
        let m = nuevo($key, "");
        let id = ui::view!($ui => TextArea {
            key: $key, text: bind(m.texto),
            on_enter: action(m.sonda), on_change: action(m.cambio)
            $($extra)*
        });
        ubicar($key, id);
        id
    }};
}

/// Ficha de cliente: nombre, apellido, notas, clave y código sensible.
fn ficha(ui: &mut UiContext<'_>) {
    montar!(ui, campo "nombre");
    montar!(ui, campo "apellido");
    montar!(ui, area "notas");
    montar!(ui, campo "clave", secure: true);
    montar!(ui, campo "codigo", sensitive: true);
    montar!(ui, campo "ciudad", restore_focus: false);
    montar!(ui, campo "borrador", restore: false);
}

/// Solo nombre y apellido.
fn corta(ui: &mut UiContext<'_>) {
    montar!(ui, campo "nombre");
    montar!(ui, campo "apellido");
}

/// Nombre enfocado con "Gómez" escrito; devuelve la generación.
fn con_nombre(root: fn(&mut UiContext<'_>)) -> Gen {
    let mut a = arrancar(None, None, root);
    a.enfocar("nombre");
    escribir(&mut a, "nombre", "Gómez");
    a
}

fn version(bytes: &[u8]) -> u8 {
    bytes[3]
}

fn contar(bytes: &[u8], texto: &str) -> usize {
    bytes
        .windows(texto.len())
        .filter(|w| *w == texto.as_bytes())
        .count()
}

/// Recalcula longitud y CRC-32/ISO-HDLC como el formato `NRS`.
fn sellar(bytes: &mut [u8]) {
    let body = (bytes.len() - 12) as u32;
    bytes[4..8].copy_from_slice(&body.to_le_bytes());
    let mut crc = !0_u32;
    for byte in bytes[..8].iter().chain(&bytes[12..]) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0_u32.wrapping_sub(crc & 1));
        }
    }
    bytes[8..12].copy_from_slice(&(!crc).to_le_bytes());
}

// ================================================= B: foco básico (6)

#[test]
fn b01_campo_enfocado_vuelve_con_foco_y_texto() {
    let _l = lock();
    let a = con_nombre(ficha);
    let bytes = a.bytes();
    assert_eq!(version(&bytes), b'5');
    drop(a);
    let mut b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(sonda(&mut b, "nombre"), snap("Gómez", 5, None));
    assert_eq!(b.registry.focus_phase(), FocusPhase::Applied);
    assert_eq!(b.registry.stats().focus_restored, 1);
}

#[test]
fn b02_area_enfocada_vuelve() {
    let _l = lock();
    let mut a = arrancar(None, None, ficha);
    a.enfocar("notas");
    escribir(&mut a, "notas", "línea uno");
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), Some(id("notas")));
    assert_eq!(sonda(&mut b, "notas"), snap("línea uno", 9, None));
}

#[test]
fn b03_cursor_y_seleccion_no_cambian_al_enfocar() {
    let _l = lock();
    let mut a = con_nombre(ficha);
    seleccionar(&mut a, "nombre", 2);
    let antes = sonda(&mut a, "nombre");
    assert_eq!(antes, snap("Gómez", 3, Some((5, 3))));
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(sonda(&mut b, "nombre"), antes);
}

#[test]
fn b04_lo_que_se_teclea_va_al_editor_restaurado() {
    let _l = lock();
    let a = con_nombre(ficha);
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, ficha);
    teclear(&mut b, "z");
    assert_eq!(campo("nombre").0.texto.get(), "Gómezz");
    assert_eq!(campo("apellido").0.texto.get(), "");
}

#[test]
fn b05_origen_del_foco() {
    let _l = lock();
    let a = con_nombre(ficha);
    assert_eq!(a.tree.focus_origin(), Some(FocusOrigin::Programmatic));
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focus_origin(), Some(FocusOrigin::Restoration));
    b.tree.set_focus(None);
    assert_eq!(b.tree.focus_origin(), None);
}

#[test]
fn b06_desactivado_o_sin_restauracion() {
    let _l = lock();
    // Política `Off`: ni se guarda ni vuelve.
    let mut a = arrancar_con(config().focus(FocusRestore::Off), None, None, ficha);
    a.enfocar("nombre");
    escribir(&mut a, "nombre", "Gómez");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5', "sin foco no hay NRS5");
    drop(a);
    let b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), None);
    drop(b);
    // Sin restauración: nada se registra ni se enfoca.
    let mut c = iniciar(None, None, ficha);
    c.enfocar("nombre");
    assert_eq!(c.registry.stats().registered, 0);
    assert_eq!(c.registry.focus_phase(), FocusPhase::Idle);
}

// ================================================= I: identidad (6)

fn ambiguos(ui: &mut UiContext<'_>) {
    let m = nuevo("uno", "");
    let uno = ui::view!(ui => TextField { key: "igual", text: bind(m.texto) });
    ubicar("uno", uno);
    let m = nuevo("dos", "");
    let dos = ui::view!(ui => TextField { key: "igual", text: bind(m.texto) });
    ubicar("dos", dos);
}

#[test]
fn i01_identidad_repetida_no_guarda_foco() {
    let _l = lock();
    let mut a = arrancar(None, None, ambiguos);
    a.enfocar("dos");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    drop(a);
    let b = arrancar(Some(&bytes), None, ambiguos);
    assert_eq!(b.tree.focused(), None);
}

fn renombrado(ui: &mut UiContext<'_>) {
    montar!(ui, campo "nombre_cliente");
    montar!(ui, campo "apellido");
}

#[test]
fn i02_editor_renombrado_no_hereda_el_foco() {
    let _l = lock();
    let a = con_nombre(corta);
    let bytes = a.bytes();
    drop(a);
    let b = arrancar(Some(&bytes), None, renombrado);
    assert_eq!(b.tree.focused(), None, "nunca por parecido");
    assert_eq!(b.registry.focus_phase(), FocusPhase::AwaitingWidget);
}

fn manual(ui: &mut UiContext<'_>) {
    let m = nuevo("libre", "");
    let _ = &m;
    let id = ui.text_field().mount().unwrap().id();
    ubicar("libre", id);
    montar!(ui, campo "nombre");
}

#[test]
fn i03_editor_sin_identidad_no_guarda_foco() {
    let _l = lock();
    let mut a = arrancar(None, None, manual);
    a.enfocar("libre");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    drop(a);
    let b = arrancar(Some(&bytes), None, manual);
    assert_eq!(b.tree.focused(), None);
}

#[ui::component]
fn Caja(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let m = nuevo(&nombre, "");
    let id = ui::view!(ui => TextField { key: "editor", text: bind(m.texto), on_enter: action(m.sonda) });
    ubicar(&nombre, id);
    id
}

fn cajas(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Column {
        key: "cajas",
        Caja { key: "a", nombre: "a" }
        Caja { key: "b", nombre: "b" }
    });
}

#[test]
fn i04_mismo_nombre_en_scopes_distintos() {
    let _l = lock();
    let mut a = arrancar(None, None, cajas);
    a.enfocar("b");
    escribir(&mut a, "b", "Ruiz");
    let bytes = a.bytes();
    drop(a);
    let b = arrancar(Some(&bytes), None, cajas);
    assert_eq!(b.tree.focused(), Some(id("b")));
}

#[test]
fn i05_restore_false_no_guarda_foco() {
    let _l = lock();
    let mut a = arrancar(None, None, ficha);
    a.enfocar("borrador");
    escribir(&mut a, "borrador", "Paz");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    drop(a);
    let b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(campo("borrador").0.texto.get(), "");
}

#[test]
fn i06_restore_focus_false_conserva_texto_sin_foco() {
    let _l = lock();
    let mut a = arrancar(None, None, ficha);
    a.enfocar("ciudad");
    escribir(&mut a, "ciudad", "Rosario");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    drop(a);
    let mut b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(sonda(&mut b, "ciudad"), snap("Rosario", 7, None));
}

// ================================================= N: navegación (6)

fn paginas(con_detalle: bool) -> Navigator {
    let nav = Navigator::new();
    nav.route("lista", |ui, _| {
        montar!(ui, campo "buscar");
    });
    if con_detalle {
        nav.route("detalle", |ui, _| {
            montar!(ui, campo "nombre");
            montar!(ui, area "notas");
        });
    }
    nav.route("editar", |ui, _| {
        montar!(ui, campo "telefono");
    });
    nav.start("lista");
    nav
}

/// Detalle encima de lista, con el nombre enfocado.
fn en_detalle() -> Vec<u8> {
    let nav = paginas(true);
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    nav.push("detalle");
    a.frames(2);
    a.enfocar("nombre");
    escribir(&mut a, "nombre", "Pérez");
    a.bytes()
}

#[test]
fn n01_foco_en_la_pagina_visible() {
    let _l = lock();
    let bytes = en_detalle();
    let nav = paginas(true);
    let b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("detalle"));
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert!(!montado("buscar"), "la página cubierta no se monta");
}

#[test]
fn n02_foco_de_una_pagina_cubierta_no_vuelve() {
    let _l = lock();
    let nav = paginas(true);
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    a.enfocar("buscar");
    nav.push("detalle");
    a.frames(2);
    // P049: la página cubierta suelta el foco.
    assert_eq!(a.tree.focused(), None);
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    drop(a);
    let nav = paginas(true);
    let mut b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    assert!(nav.pop());
    b.frames(2);
    assert_eq!(nav.current().as_deref(), Some("lista"));
    assert_eq!(b.tree.focused(), None);
}

#[test]
fn n03_push_tras_restaurar_no_hereda_el_foco() {
    let _l = lock();
    let bytes = en_detalle();
    let nav = paginas(true);
    let mut b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    nav.push("editar");
    b.frames(2);
    assert_eq!(b.tree.focused(), None);
    teclear_si_hay(&mut b);
    assert_eq!(
        campo("nombre").0.texto.get(),
        "Pérez",
        "nada escribe en la página tapada"
    );
}

fn teclear_si_hay(g: &mut Gen) {
    if let Some(widget) = g.tree.focused() {
        tecla(g, widget, EngineKey::Character('x'), false, Some('x'));
    }
}

#[test]
fn n04_replace_tras_restaurar() {
    let _l = lock();
    let bytes = en_detalle();
    let nav = paginas(true);
    let mut b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    nav.replace("editar");
    b.frames(2);
    assert_eq!(nav.current().as_deref(), Some("editar"));
    assert_eq!(b.tree.focused(), None);
}

#[test]
fn n05_pop_tras_restaurar_no_enfoca_la_anterior() {
    let _l = lock();
    let bytes = en_detalle();
    let nav = paginas(true);
    let mut b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    assert!(nav.pop());
    b.frames(2);
    assert_eq!(nav.current().as_deref(), Some("lista"));
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.stats().focus_restored, 1);
}

#[test]
fn n06_pagina_que_ya_no_existe() {
    let _l = lock();
    let bytes = en_detalle();
    let nav = paginas(false);
    let b = arrancar(Some(&bytes), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("lista"));
    assert_eq!(b.tree.focused(), None);
    assert_ne!(b.registry.focus_phase(), FocusPhase::Applied);
}

// ================================================= D: diferida (8)

fn con_espera(ui: &mut UiContext<'_>) {
    let hold = restore::hold(ui);
    ESPERA.with(|e| *e.borrow_mut() = Some(hold));
    corta(ui);
}

fn soltar(g: &mut Gen, descartar: bool) {
    let hold = ESPERA.with(|e| e.borrow_mut().take()).expect("sin espera");
    if descartar {
        hold.discard();
    } else {
        hold.release();
    }
    g.frames(2);
}

#[test]
fn d01_espera_al_modelo_y_luego_enfoca() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.focus_phase(), FocusPhase::AwaitingData);
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(sonda(&mut b, "nombre"), snap("Gómez", 5, None));
}

#[test]
fn d02_descartar_la_espera_descarta_el_foco() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    soltar(&mut b, true);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.focus_phase(), FocusPhase::Discarded);
}

thread_local! {
    static VISIBLE: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
}

fn condicional(ui: &mut UiContext<'_>) {
    let visible = Signal::new(false);
    VISIBLE.with(|v| *v.borrow_mut() = Some(visible.clone()));
    montar!(ui, campo "apellido");
    let _ = ui::view!(ui => Column {
        key: "extra",
        if visible {
            Caja { key: "tarde", nombre: "tarde" }
        }
    });
}

#[test]
fn d03_editor_que_se_monta_despues() {
    let _l = lock();
    let mut a = arrancar(None, None, condicional);
    VISIBLE.with(|v| v.borrow().as_ref().unwrap().set(true));
    a.frames(2);
    a.enfocar("tarde");
    escribir(&mut a, "tarde", "Luna");
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, condicional);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.focus_phase(), FocusPhase::AwaitingWidget);
    VISIBLE.with(|v| v.borrow().as_ref().unwrap().set(true));
    b.frames(2);
    assert_eq!(b.tree.focused(), Some(id("tarde")));
}

#[test]
fn d04_foco_sin_destino_viaja_a_la_siguiente_captura() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let b = arrancar(Some(&bytes), None, renombrado);
    let otra = b.bytes();
    assert_eq!(version(&otra), b'5', "el foco que espera sigue guardado");
    drop(b);
    let c = arrancar(Some(&otra), None, corta);
    assert_eq!(c.tree.focused(), Some(id("nombre")));
}

#[test]
fn d05_cambio_de_dueno_antes_de_aplicar() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    b.registry.change_owner("cuenta-2");
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), None);
    assert_ne!(version(&b.bytes()), b'5');
}

#[test]
fn d06_descartar_pendientes_descarta_el_foco() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    b.registry.discard_pending();
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.focus_phase(), FocusPhase::Discarded);
}

#[test]
fn d07_se_aplica_una_sola_vez() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, corta);
    b.tree.set_focus(None);
    b.frames(5);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.stats().focus_restored, 1);
}

#[test]
fn d08_el_borrador_llega_antes_que_el_foco() {
    let _l = lock();
    let mut a = con_nombre(corta);
    seleccionar(&mut a, "nombre", 3);
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, con_espera);
    campo("nombre").0.texto.set(String::new());
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(sonda(&mut b, "nombre"), snap("Gómez", 2, Some((5, 2))));
    assert_eq!(b.registry.stats().superseded, 0);
}

// ================================================= U: el usuario gana (6)

#[test]
fn u01_interaccion_mientras_espera_cancela() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    b.tree.note_user_interaction();
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.focus_phase(), FocusPhase::Cancelled);
    assert_eq!(b.registry.stats().focus_cancelled, 1);
}

#[test]
fn u02_el_usuario_enfoca_otro_campo() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    b.enfocar("apellido");
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), Some(id("apellido")));
    assert_eq!(b.registry.focus_phase(), FocusPhase::Cancelled);
}

fn con_autofoco(ui: &mut UiContext<'_>) {
    corta(ui);
    let apellido = id("apellido");
    ui.tree_mut().set_focus(Some(apellido));
}

#[test]
fn u03_la_app_enfoca_otra_cosa_al_montar() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let b = arrancar(Some(&bytes), None, con_autofoco);
    assert_eq!(b.tree.focused(), Some(id("apellido")));
    assert_eq!(b.registry.focus_phase(), FocusPhase::Cancelled);
}

#[test]
fn u04_texto_del_ime_mientras_espera_cancela() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, con_espera);
    let _ = b.tree.dispatch_ime(&ImeEvent::Commit("x".into()));
    soltar(&mut b, false);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.registry.focus_phase(), FocusPhase::Cancelled);
}

#[test]
fn u05_teclado_cerrado_por_el_usuario_no_vuelve() {
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(TECLADO);
    // BACK con el teclado abierto: el motor deja de pedirlo.
    a.tree.set_ime_active(id("nombre"), false);
    a.teclado(0.0);
    let bytes = a.bytes();
    drop(a);
    let b = arrancar(Some(&bytes), None, corta);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(b.tree.ime_active(), None, "foco sin teclado");
    assert_eq!(b.registry.stats().focus_keyboard, 0);
}

#[test]
fn u06_tras_aplicar_el_usuario_manda() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let mut b = arrancar(Some(&bytes), None, corta);
    b.enfocar("apellido");
    teclear(&mut b, "Paz");
    b.frames(3);
    assert_eq!(b.tree.focused(), Some(id("apellido")));
    assert_eq!(campo("apellido").0.texto.get(), "Paz");
    assert_eq!(campo("nombre").0.texto.get(), "Gómez");
}

// ================================================= S: scroll (6)

/// Formulario largo con un editor cerca del final de la pantalla.
fn largo(ui: &mut UiContext<'_>) {
    let m = nuevo("abajo", "");
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
            Row { key: "a", height: 900, Text { key: "ta", text: "·" } }
            TextField { key: "abajo", text: bind(m.texto), on_enter: action(m.sonda) }
            Row { key: "b", height: 900, Text { key: "tb", text: "·" } }
        }
    });
    anotar("formulario", scroll);
    let column = ui.tree().children(scroll)[0];
    let editor = ui.tree().children(column)[1];
    ubicar("abajo", editor);
}

fn y(g: &Gen) -> f32 {
    g.tree.scroll_offset(raiz("formulario"))[1]
}

/// Borde inferior del editor respecto del viewport.
fn fondo_del_editor(g: &Gen) -> f32 {
    let scroll = raiz("formulario");
    let mut top = 0.0;
    let mut current = id("abajo");
    let alto = g.tree.layout(current).unwrap().size.height;
    while current != scroll {
        top += g.tree.layout(current).unwrap().location.y;
        current = g.tree.parent(current).unwrap();
    }
    top - y(g) + alto
}

/// Editor visible a 300 px del borde superior, enfocado.
fn largo_enfocado(teclado: bool) -> Vec<u8> {
    let mut a = arrancar(None, None, largo);
    let _ = a.tree.set_scroll_offset(raiz("formulario"), [0.0, 600.0]);
    a.frames(2);
    a.enfocar("abajo");
    escribir(&mut a, "abajo", "Calle 9");
    if teclado {
        a.teclado(TECLADO);
        // El revelado ya lo dejó visible; se vuelve a la posición de prueba
        // con el teclado abierto.
    }
    let bytes = a.bytes();
    drop(a);
    bytes
}

#[test]
fn s01_sin_teclado_el_foco_no_mueve_el_scroll() {
    let _l = lock();
    let bytes = largo_enfocado(false);
    let mut b = arrancar(Some(&bytes), None, largo);
    b.frames(3);
    assert_eq!(b.tree.focused(), Some(id("abajo")));
    assert!((y(&b) - 600.0).abs() <= 0.5, "offset {}", y(&b));
}

#[test]
fn s02_con_teclado_revela_lo_minimo() {
    let _l = lock();
    let bytes = largo_enfocado(false);
    let mut b = arrancar(Some(&bytes), None, largo);
    b.frames(2);
    let antes = y(&b);
    assert!(
        fondo_del_editor(&b) > VIEWPORT[1] - TECLADO,
        "precondición: quedaría tapado"
    );
    b.teclado(TECLADO);
    let despues = y(&b);
    assert!(
        fondo_del_editor(&b) <= VIEWPORT[1] - TECLADO + 0.5,
        "tapado"
    );
    assert!(
        despues > antes && despues - antes < 150.0,
        "{antes} → {despues}"
    );
}

#[test]
fn s03_sin_oscilacion() {
    let _l = lock();
    let bytes = largo_enfocado(false);
    let mut b = arrancar(Some(&bytes), None, largo);
    b.teclado(TECLADO);
    let fijo = y(&b);
    for _ in 0..10 {
        b.frame();
        assert_eq!(y(&b), fijo);
    }
}

#[test]
fn s04_editor_ya_visible_no_mueve() {
    let _l = lock();
    let mut a = arrancar(None, None, largo);
    let _ = a.tree.set_scroll_offset(raiz("formulario"), [0.0, 850.0]);
    a.frames(2);
    a.enfocar("abajo");
    let bytes = a.bytes();
    drop(a);
    let mut b = arrancar(Some(&bytes), None, largo);
    b.frames(2);
    let antes = y(&b);
    b.teclado(TECLADO);
    assert_eq!(y(&b), antes);
}

#[test]
fn s05_el_scroll_restaurado_no_se_cancela() {
    let _l = lock();
    let bytes = largo_enfocado(false);
    let mut b = arrancar(Some(&bytes), None, largo);
    b.frames(3);
    let stats = b.registry.stats();
    assert_eq!(stats.scrolls_applied, 1);
    assert_eq!(stats.scrolls_cancelled, 0);
    assert_eq!(stats.focus_restored, 1);
}

#[test]
fn s06_solo_foco_con_teclado_guardado() {
    let _l = lock();
    let bytes = largo_enfocado(true);
    let mut b = arrancar_con(
        config().focus(FocusRestore::FocusOnly),
        Some(&bytes),
        None,
        largo,
    );
    b.frames(2);
    assert_eq!(b.tree.focused(), Some(id("abajo")));
    assert_eq!(b.tree.ime_active(), None);
}

// ================================================= X: seguridad (8)

#[test]
fn x01_campo_seguro() {
    let _l = lock();
    let mut a = arrancar(None, None, ficha);
    a.enfocar("clave");
    escribir(&mut a, "clave", SECRETO);
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    assert_eq!(contar(&bytes, SECRETO), 0);
    assert_eq!(contar(&bytes, "clave"), 0);
    drop(a);
    let b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), None);
}

#[test]
fn x02_campo_sensible() {
    let _l = lock();
    let mut a = arrancar(None, None, ficha);
    a.enfocar("codigo");
    escribir(&mut a, "codigo", SECRETO);
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    assert_eq!(contar(&bytes, SECRETO), 0);
    drop(a);
    let b = arrancar(Some(&bytes), None, ficha);
    assert_eq!(b.tree.focused(), None);
}

thread_local! {
    static PROTEGIDA: RefCell<Option<Signal<String>>> = const { RefCell::new(None) };
}

fn senal_sensible(ui: &mut UiContext<'_>) {
    let m = nuevo("pin", "");
    m.texto.mark_sensitive();
    PROTEGIDA.with(|p| *p.borrow_mut() = Some(m.texto.clone()));
    let id = ui::view!(ui => TextField { key: "pin", text: bind(m.texto) });
    ubicar("pin", id);
    corta(ui);
}

#[test]
fn x03_editor_de_una_senal_sensible() {
    let _l = lock();
    let mut a = arrancar(None, None, senal_sensible);
    a.enfocar("pin");
    escribir(&mut a, "pin", "4321");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5');
    assert_eq!(contar(&bytes, "4321"), 0);
}

#[test]
fn x04_la_entrada_de_foco_no_lleva_texto() {
    let _l = lock();
    let mut con = arrancar(None, None, corta);
    con.enfocar("nombre");
    escribir(&mut con, "nombre", SECRETO);
    let bytes_con = con.bytes();
    drop(con);
    let mut sin = arrancar_con(config().focus(FocusRestore::Off), None, None, corta);
    sin.enfocar("nombre");
    escribir(&mut sin, "nombre", SECRETO);
    let bytes_sin = sin.bytes();
    // El borrador viaja en su entrada de editor; el foco no lo repite.
    assert_eq!(contar(&bytes_con, SECRETO), contar(&bytes_sin, SECRETO));
    // Ruta compartida (2) + nombre (1 + 7) + tipo y edad (2) + marcas y
    // proceso (9).
    assert_eq!(bytes_con.len() - bytes_sin.len(), 2 + 8 + 2 + 9);
}

#[test]
fn x05_cambio_de_dueno_antes_de_guardar() {
    let _l = lock();
    let a = con_nombre(corta);
    a.registry.change_owner("cuenta-2");
    let bytes = a.bytes();
    assert_ne!(version(&bytes), b'5', "el foco era de la cuenta anterior");
}

#[test]
fn x06_captura_de_otra_cuenta() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let registry = RestorationRegistry::new(Config::new("qa013i").owner("cuenta-2"));
    assert!(registry.load_bytes(&bytes).is_err());
    let b = iniciar(Some(registry), None, corta);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(campo("nombre").0.texto.get(), "");
}

fn ahora_sensible(ui: &mut UiContext<'_>) {
    montar!(ui, campo "nombre", sensitive: true);
    montar!(ui, campo "apellido");
}

#[test]
fn x07_campo_que_paso_a_ser_sensible() {
    let _l = lock();
    let bytes = con_nombre(corta).bytes();
    let b = arrancar(Some(&bytes), None, ahora_sensible);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(campo("nombre").0.texto.get(), "");
    assert_eq!(b.registry.focus_phase(), FocusPhase::Discarded);
}

#[test]
fn x08_contadores_y_depuracion_sin_claves() {
    let _l = lock();
    let a = con_nombre(corta);
    let texto = format!("{:?} {:?}", a.registry, a.registry.capture().unwrap());
    assert_eq!(contar(texto.as_bytes(), "Gómez"), 0);
    assert_eq!(contar(texto.as_bytes(), "nombre"), 0);
}

// ================================================= L: ciclo de vida (5)

const PASO: &str = "QA013I_PASO";
const ARCHIVO: &str = "QA013I_ARCHIVO";

/// Mitad de [`l01_muerte_del_proceso_sin_teclado`].
#[test]
#[ignore = "lo lanza l01 en un proceso propio"]
fn proceso_hijo() {
    let archivo = std::env::var(ARCHIVO).unwrap();
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(TECLADO);
    assert_eq!(a.tree.ime_active(), Some(id("nombre")));
    std::fs::write(&archivo, a.bytes()).unwrap();
}

#[test]
fn l01_muerte_del_proceso_sin_teclado() {
    let archivo = std::env::temp_dir().join(format!("qa013i-{}.nrs", std::process::id()));
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "proceso_hijo", "--ignored", "--test-threads=1"])
        .env(PASO, "captura")
        .env(ARCHIVO, &archivo)
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(&archivo).unwrap();
    let _ = std::fs::remove_file(&archivo);
    let _l = lock();
    let mut b = arrancar(Some(&bytes), None, corta);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(b.tree.ime_active(), None, "otro proceso: sin teclado");
    assert_eq!(b.registry.stats().focus_keyboard, 0);
    // Un toque sigue pudiendo abrirlo: el editor está listo.
    teclear(&mut b, "a");
    assert_eq!(campo("nombre").0.texto.get(), "Gómeza");
}

#[test]
fn l02_recreacion_en_el_mismo_proceso_reabre_el_teclado() {
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(TECLADO);
    let bytes = a.bytes();
    drop(a);
    let b = arrancar(Some(&bytes), None, corta);
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(b.tree.ime_active(), Some(id("nombre")));
    assert_eq!(b.registry.stats().focus_keyboard, 1);
}

/// P075: el bit guardado es la visibilidad que informó Android.
fn recrear_con(visible: &[bool], alto: f32) -> Option<WidgetId> {
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(alto);
    for v in visible {
        a.tree.set_keyboard_visible_for_test(*v);
        a.frames(1);
    }
    let bytes = a.bytes();
    drop(a);
    let b = arrancar(Some(&bytes), None, corta);
    assert_eq!(
        b.tree.focused(),
        Some(id("nombre")),
        "el foco vuelve siempre"
    );
    b.tree.ime_active()
}

#[test]
fn p075_a_cero_transitorio_y_visible_reabre() {
    let ime = recrear_con(&[true, false, true], TECLADO);
    assert_eq!(ime, Some(id("nombre")));
}

#[test]
fn p075_b_oculto_por_el_sistema_no_reabre() {
    // Aunque la altura del frame anterior siga publicada.
    assert_eq!(recrear_con(&[true, false], TECLADO), None);
}

#[test]
fn p075_c_teclado_flotante_reabre() {
    assert_eq!(recrear_con(&[true], 0.0), Some(id("nombre")));
}

#[test]
fn p075_d_cambio_de_editor_antes_de_recrear() {
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(TECLADO);
    a.tree.set_keyboard_visible_for_test(true);
    a.enfocar("apellido");
    let bytes = a.bytes();
    drop(a);
    let b = arrancar(Some(&bytes), None, corta);
    assert_eq!(b.tree.focused(), Some(id("apellido")));
    assert_eq!(b.tree.ime_active(), Some(id("apellido")));
}

#[test]
fn p075_e_otra_cuenta_no_hereda_teclado() {
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(TECLADO);
    a.tree.set_keyboard_visible_for_test(true);
    a.frames(1);
    let bytes = a.bytes();
    drop(a);
    let registry = RestorationRegistry::new(config().owner("cuenta-2"));
    assert_eq!(registry.load_bytes(&bytes), Err(LoadError::OtherOwner));
    let b = iniciar(Some(registry), None, corta);
    assert_eq!(b.tree.focused(), None);
    assert_eq!(b.tree.ime_active(), None);
}

#[test]
fn l03_solo_foco_no_reabre() {
    let _l = lock();
    let mut a = con_nombre(corta);
    a.teclado(TECLADO);
    let bytes = a.bytes();
    drop(a);
    let b = arrancar_con(
        config().focus(FocusRestore::FocusOnly),
        Some(&bytes),
        None,
        corta,
    );
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert_eq!(b.tree.ime_active(), None);
}

#[test]
fn l04_veinte_generaciones_seguidas() {
    let _l = lock();
    let mut bytes = con_nombre(corta).bytes();
    for vuelta in 0..20 {
        let mut b = arrancar(Some(&bytes), None, corta);
        assert_eq!(b.tree.focused(), Some(id("nombre")), "vuelta {vuelta}");
        assert_eq!(b.registry.stats().focus_restored, 1);
        b.frames(2);
        bytes = b.bytes();
        assert_eq!(version(&bytes), b'5');
    }
    let mut c = arrancar(Some(&bytes), None, corta);
    assert_eq!(sonda(&mut c, "nombre"), snap("Gómez", 5, None));
}

#[test]
fn l05_registro_cerrado() {
    let _l = lock();
    let a = con_nombre(corta);
    a.registry.close();
    assert!(a.registry.save_bytes().is_err());
    let bytes = con_nombre(corta).bytes();
    let registry = RestorationRegistry::new(config());
    registry.load_bytes(&bytes).unwrap();
    registry.close();
    let b = iniciar(Some(registry), None, corta);
    assert_eq!(b.tree.focused(), None);
}

// ================================================= V: datos inválidos (4)

fn nrs5() -> Vec<u8> {
    let bytes = con_nombre(corta).bytes();
    assert_eq!(version(&bytes), b'5');
    bytes
}

fn rechaza(bytes: &[u8]) -> bool {
    RestorationRegistry::new(config())
        .load_bytes(bytes)
        .is_err()
}

#[test]
fn v01_version_sin_foco_o_foco_sin_version() {
    let _l = lock();
    let mut sin = arrancar(None, None, corta);
    escribir(&mut sin, "nombre", "Gómez");
    let mut bytes = sin.bytes();
    assert_eq!(version(&bytes), b'3');
    bytes[3] = b'5';
    sellar(&mut bytes);
    assert!(rechaza(&bytes), "NRS5 sin foco");
    let mut bytes = nrs5();
    for anterior in *b"34" {
        bytes[3] = anterior;
        sellar(&mut bytes);
        assert!(rechaza(&bytes), "foco en NRS{}", anterior as char);
    }
}

#[test]
fn v02_marcas_desconocidas() {
    let _l = lock();
    let mut bytes = nrs5();
    // El foco es la última entrada: marcas u8 y proceso u64.
    let marcas = bytes.len() - 9;
    assert!(bytes[marcas] <= 1);
    bytes[marcas] = 2;
    sellar(&mut bytes);
    assert!(rechaza(&bytes));
}

#[test]
fn v03_prefijo_o_tipo_cambiados() {
    let _l = lock();
    let original = nrs5();
    let prefijo = original
        .windows(7)
        .position(|w| w == b"\x03nombre")
        .expect("entrada de foco");
    let mut bytes = original.clone();
    bytes[prefijo] = 1;
    sellar(&mut bytes);
    assert!(rechaza(&bytes), "foco con prefijo de editor");
    let mut bytes = original;
    // Tipo 18 dentro de un Option: no existe.
    let tipo = prefijo + 7;
    assert_eq!(bytes[tipo], 18);
    bytes[tipo] = 18 | (1 << 5);
    sellar(&mut bytes);
    assert!(rechaza(&bytes));
}

#[test]
fn v04_corrupcion_y_truncado_sin_panico() {
    let _l = lock();
    let bytes = nrs5();
    for index in 0..bytes.len() {
        let mut roto = bytes.clone();
        roto[index] ^= 0x5a;
        assert!(rechaza(&roto), "byte {index}");
    }
    for len in 0..bytes.len() {
        let mut corto = bytes[..len].to_vec();
        if corto.len() >= 12 {
            sellar(&mut corto);
        }
        assert!(rechaza(&corto), "{len} bytes");
    }
}

// ================================================= H: Hot Reload (5)

#[cfg(debug_assertions)]
mod caliente {
    use super::*;

    const VISTA: &str = r#"Column { key: "ficha",
        TextField { key: "nombre" }
        TextField { key: "apellido" }
    }"#;

    fn ir(source: &str) -> String {
        ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
    }

    fn vista(ui: &mut UiContext<'_>) {
        let raiz = ui::view!(ui => Column { key: "ficha",
            TextField { key: "nombre" }
            TextField { key: "apellido" }
        });
        anotar("ficha", raiz);
    }

    fn editor(g: &Gen, index: usize) -> WidgetId {
        g.tree.children(raiz("ficha"))[index]
    }

    fn montar_vista() -> (Gen, String) {
        let mut a = arrancar(None, None, vista);
        let id = ui::hot::last_registered_view_id().unwrap();
        let nombre = editor(&a, 0);
        a.tree.set_focus(Some(nombre));
        a.frames(1);
        (a, id)
    }

    fn aplicar(g: &mut Gen, id: &str, fuente: &str) {
        ui::hot::apply(&mut g.tree, id, &ir(fuente)).expect("aplicable en caliente");
        g.frames(2);
    }

    #[test]
    fn h01_cambio_de_estilo_conserva_foco_y_captura() {
        let _l = lock();
        let (mut a, id) = montar_vista();
        aplicar(
            &mut a,
            &id,
            &VISTA.replace(
                r#"key: "ficha","#,
                r##"key: "ficha", background: "#336699","##,
            ),
        );
        let nombre = editor(&a, 0);
        assert_eq!(a.tree.focused(), Some(nombre));
        let bytes = a.bytes();
        assert_eq!(version(&bytes), b'5');
        drop(a);
        let b = arrancar(Some(&bytes), None, vista);
        assert_eq!(b.tree.focused(), Some(editor(&b, 0)));
    }

    #[test]
    fn h02_restore_focus_false_en_caliente() {
        let _l = lock();
        let (mut a, id) = montar_vista();
        aplicar(
            &mut a,
            &id,
            &VISTA.replace(
                r#"TextField { key: "nombre" }"#,
                r#"TextField { key: "nombre", restore_focus: false }"#,
            ),
        );
        assert_ne!(version(&a.bytes()), b'5');
    }

    #[test]
    fn h03_quitar_restore_focus_false_en_caliente() {
        let _l = lock();
        let (mut a, id) = montar_vista();
        let sin = VISTA.replace(
            r#"TextField { key: "nombre" }"#,
            r#"TextField { key: "nombre", restore_focus: false }"#,
        );
        aplicar(&mut a, &id, &sin);
        aplicar(&mut a, &id, VISTA);
        let enfocado = a.tree.focused();
        assert!(enfocado.is_some());
        assert_eq!(version(&a.bytes()), b'5');
    }

    #[test]
    fn h04_reestructurar_no_duplica_el_foco() {
        let _l = lock();
        let (mut a, id) = montar_vista();
        let otra = r#"Column { key: "ficha",
            TextField { key: "apellido" }
            TextField { key: "nombre" }
            TextField { key: "ciudad" }
        }"#;
        let _ = ui::hot::apply(&mut a.tree, &id, &ir(otra));
        a.frames(2);
        let bytes = a.bytes();
        // Como mucho una entrada de foco: la decodificación lo exige.
        assert!(
            RestorationRegistry::new(config())
                .load_bytes(&bytes)
                .is_ok()
        );
    }

    #[test]
    fn h05_sensible_en_caliente_deja_de_guardar_el_foco() {
        let _l = lock();
        let (mut a, id) = montar_vista();
        aplicar(
            &mut a,
            &id,
            &VISTA.replace(
                r#"TextField { key: "nombre" }"#,
                r#"TextField { key: "nombre", sensitive: true }"#,
            ),
        );
        assert_eq!(
            a.tree.focused(),
            Some(editor(&a, 0)),
            "el hot reload conserva el foco"
        );
        assert_ne!(version(&a.bytes()), b'5', "pero ya no se guarda");
    }
}
