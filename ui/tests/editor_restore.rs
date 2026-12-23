//! 013-G: estado de edición de `TextField` y `TextArea` entre generaciones y
//! procesos, con `App`, `view!`, `Navigator` y teclado reales.
//!
//! La primera versión de este archivo se escribió contra el motor anterior a
//! 013-G y solo usa API que ya existía: el texto se escribe con teclas, el
//! cursor y la selección se mueven con teclas, y se observan con `on_enter`,
//! que recibe el texto confirmado, el cursor y la selección dirigida. Así la
//! misma prueba documenta qué se perdía antes y qué se conserva ahora.
//!
//! Todos los textos son sintéticos.

#![allow(missing_docs)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::{FrameInfo, ImeEvent};
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::tree::{WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, RestorationRegistry, Snapshot};
use ui::{TextEditSnapshot, UiContext};

const SECRETO: &str = "QA013G_SECRETO_ÑÁ🔑";

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ modelo

/// Editores montados por nombre, con su widget cuando ya se conoce.
type Campos = BTreeMap<String, (Rc<Campo>, Option<WidgetId>)>;
/// Formulario de un solo editor.
type Form = fn(&mut UiContext<'_>);

/// Un editor y lo que la prueba observa de él.
struct Campo {
    texto: Signal<String>,
    cambios: Cell<u32>,
    sonda: RefCell<Option<TextEditSnapshot>>,
    /// Solo [`sonda`] usa Enter para mirar; si no, Enter escribe.
    mirando: Cell<bool>,
}

impl Campo {
    fn cambio(&self) {
        self.cambios.set(self.cambios.get() + 1);
    }

    /// `on_enter`: guarda lo que ve el editor y consume la tecla, solo al
    /// mirar.
    fn sonda(&self, snapshot: &TextEditSnapshot) -> bool {
        if !self.mirando.get() {
            return false;
        }
        *self.sonda.borrow_mut() = Some(snapshot.clone());
        true
    }
}

thread_local! {
    static CAMPOS: RefCell<Campos> = RefCell::default();
}

fn nuevo(nombre: &str, inicial: &str) -> Rc<Campo> {
    let campo = Rc::new(Campo {
        texto: Signal::new(inicial.to_string()),
        cambios: Cell::new(0),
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

fn olvidar_campos() {
    CAMPOS.with(|c| c.borrow_mut().clear());
}

// --------------------------------------------------------------- generación

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
}

impl Gen {
    fn frame(&mut self) {
        let _ = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

/// Lo que viaja entre dos generaciones.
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
    Config::new("qa013g").owner("cuenta-1")
}

fn arrancar(
    carga: Option<Carga>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let registry = RestorationRegistry::new(config());
    match carga {
        Some(Carga::Memoria(snapshot)) => registry.load(snapshot).unwrap(),
        Some(Carga::Bytes(bytes)) => registry.load_bytes(&bytes).unwrap(),
        None => {}
    }
    iniciar(registry, true, nav, root)
}

/// Generación con un registro ya preparado; `restaurar: false` monta la app sin
/// restauración.
fn iniciar(
    registry: RestorationRegistry,
    restaurar: bool,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    olvidar_campos();
    let mut app = App::new("QA");
    if restaurar {
        app = app.restoration(registry.clone());
    }
    app = match nav {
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

// ------------------------------------------------------------------ teclado

fn tecla(g: &mut Gen, nombre: &str, key: EngineKey, shift: bool) {
    let (_, id) = campo(nombre);
    let info = KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers {
            shift,
            ..KeyModifiers::default()
        },
    };
    assert!(
        g.tree.invoke_on_key(id, &info),
        "tecla {key:?} no consumida"
    );
    g.frame();
}

fn escribir(g: &mut Gen, nombre: &str, texto: &str) {
    let (_, id) = campo(nombre);
    for c in texto.chars() {
        let key = if c == '\n' {
            EngineKey::Enter
        } else {
            EngineKey::Character(c)
        };
        let info = KeyInfo {
            key,
            text: (c != '\n').then_some(c),
            modifiers: KeyModifiers::default(),
        };
        assert!(g.tree.invoke_on_key(id, &info), "tecla {c:?} no consumida");
    }
    g.frame();
}

fn veces(g: &mut Gen, nombre: &str, key: EngineKey, shift: bool, n: usize) {
    for _ in 0..n {
        tecla(g, nombre, key, shift);
    }
}

/// Texto, cursor y selección dirigida que ve el editor, sin cambiarlos.
fn sonda(g: &mut Gen, nombre: &str) -> TextEditSnapshot {
    let (campo, id) = campo(nombre);
    campo.sonda.take();
    let info = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    campo.mirando.set(true);
    let _ = g.tree.invoke_on_key(id, &info);
    campo.mirando.set(false);
    campo.sonda.take().expect("on_enter no llegó")
}

// ------------------------------------------------------------ formularios

/// `TextField` o `TextArea`, con o sin `bind`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Editor {
    Campo,
    CampoBind,
    Area,
    AreaBind,
}

fn montar(ui: &mut UiContext<'_>, nombre: &str, editor: Editor, inicial: &str) -> Rc<Campo> {
    let c = nuevo(nombre, inicial);
    let m = Rc::clone(&c);
    let id = match editor {
        Editor::Campo => ui::view!(ui => TextField {
            key: "editor", text: { inicial.to_string() },
            on_enter: action(m.sonda), on_change: action(m.cambio)
        }),
        Editor::CampoBind => ui::view!(ui => TextField {
            key: "editor", text: bind(m.texto),
            on_enter: action(m.sonda), on_change: action(m.cambio)
        }),
        Editor::Area => ui::view!(ui => TextArea {
            key: "editor", text: { inicial.to_string() },
            on_enter: action(m.sonda), on_change: action(m.cambio)
        }),
        Editor::AreaBind => ui::view!(ui => TextArea {
            key: "editor", text: bind(m.texto),
            on_enter: action(m.sonda), on_change: action(m.cambio)
        }),
    };
    ubicar(nombre, id);
    c
}

fn uno(editor: Editor, inicial: &'static str) -> impl for<'a> FnOnce(&mut UiContext<'a>) {
    move |ui| {
        montar(ui, "e", editor, inicial);
    }
}

fn snap(text: &str, caret: usize, selection: Option<(usize, usize)>) -> TextEditSnapshot {
    TextEditSnapshot {
        text: text.into(),
        caret,
        selection,
    }
}

// ------------------------------------------------- 5 · A-I: un editor solo

/// Escribe "hola mundo", deja el cursor en 4 y recupera en otra generación.
fn cursor_intermedio(editor: Editor, modo: Modo) {
    let mut a = arrancar(None, None, uno(editor, ""));
    escribir(&mut a, "e", "hola mundo");
    veces(&mut a, "e", EngineKey::ArrowLeft, false, 6);
    assert_eq!(sonda(&mut a, "e"), snap("hola mundo", 4, None));
    let mut b = arrancar(Some(guardar(a, modo)), None, uno(editor, ""));
    assert_eq!(
        sonda(&mut b, "e"),
        snap("hola mundo", 4, None),
        "{editor:?} {modo:?}"
    );
    let (c, _) = campo("e");
    if matches!(editor, Editor::CampoBind | Editor::AreaBind) {
        assert_eq!(c.texto.get(), "hola mundo", "la señal sigue al editor");
    }
    assert_eq!(c.cambios.get(), 0, "restaurar no es una edición");
}

#[test]
fn a_text_field_sin_bind() {
    let _l = lock();
    MODOS
        .into_iter()
        .for_each(|modo| cursor_intermedio(Editor::Campo, modo));
}

#[test]
fn b_text_field_con_bind() {
    let _l = lock();
    MODOS
        .into_iter()
        .for_each(|modo| cursor_intermedio(Editor::CampoBind, modo));
}

#[test]
fn c_text_area_sin_bind() {
    let _l = lock();
    MODOS
        .into_iter()
        .for_each(|modo| cursor_intermedio(Editor::Area, modo));
}

#[test]
fn d_text_area_con_bind() {
    let _l = lock();
    MODOS
        .into_iter()
        .for_each(|modo| cursor_intermedio(Editor::AreaBind, modo));
}

/// E: la señal también está registrada a mano con `restore::value`.
#[test]
fn e_registro_manual_y_editor() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = montar(ui, "e", Editor::CampoBind, "");
        restore::value(ui, "nombre", &c.texto);
    };
    for modo in MODOS {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "e", "José Pérez");
        veces(&mut a, "e", EngineKey::ArrowLeft, false, 6);
        let mut b = arrancar(Some(guardar(a, modo)), None, form);
        let (c, _) = campo("e");
        assert_eq!(c.texto.get(), "José Pérez", "{modo:?}");
        assert_eq!(
            c.cambios.get(),
            0,
            "{modo:?}: on_change durante la restauración"
        );
        assert_eq!(sonda(&mut b, "e"), snap("José Pérez", 4, None), "{modo:?}");
    }
}

/// F, G: borrador sobre un modelo que no cambió.
#[test]
fn f_borrador_parcial_sobre_modelo_igual() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, uno(Editor::CampoBind, "10"));
        tecla(&mut a, "e", EngineKey::Backspace, false);
        escribir(&mut a, "e", "37");
        veces(&mut a, "e", EngineKey::ArrowLeft, false, 1);
        let mut b = arrancar(Some(guardar(a, modo)), None, uno(Editor::CampoBind, "10"));
        assert_eq!(sonda(&mut b, "e"), snap("137", 2, None), "{modo:?}");
    }
}

/// H, I: selección hacia adelante e invertida.
#[test]
fn h_i_seleccion_dirigida() {
    let _l = lock();
    for (modo, invertida) in [
        (Modo::Memoria, false),
        (Modo::Memoria, true),
        (Modo::Bytes, false),
        (Modo::Bytes, true),
    ] {
        let mut a = arrancar(None, None, uno(Editor::AreaBind, ""));
        escribir(&mut a, "e", "café ñandú");
        let esperado = if invertida {
            // Ancla al final, cursor tres caracteres antes.
            veces(&mut a, "e", EngineKey::ArrowLeft, true, 3);
            snap("café ñandú", 7, Some((10, 7)))
        } else {
            veces(&mut a, "e", EngineKey::ArrowLeft, false, 10);
            veces(&mut a, "e", EngineKey::ArrowRight, false, 2);
            veces(&mut a, "e", EngineKey::ArrowRight, true, 3);
            snap("café ñandú", 5, Some((2, 5)))
        };
        assert_eq!(sonda(&mut a, "e"), esperado);
        let mut b = arrancar(Some(guardar(a, modo)), None, uno(Editor::AreaBind, ""));
        assert_eq!(
            sonda(&mut b, "e"),
            esperado,
            "{modo:?} invertida={invertida}"
        );
    }
}

/// J: un campo sensible no deja nada en la captura.
#[test]
fn j_campo_sensible() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = nuevo("clave", "");
        let m = Rc::clone(&c);
        let id = ui::view!(ui => TextField {
            key: "clave", text: bind(m.texto), secure: true, on_enter: action(m.sonda)
        });
        ubicar("clave", id);
        let c = nuevo("codigo", "");
        let m = Rc::clone(&c);
        let id = ui::view!(ui => TextArea {
            key: "codigo", text: bind(m.texto), sensitive: true, on_enter: action(m.sonda)
        });
        ubicar("codigo", id);
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "clave", SECRETO);
    escribir(&mut a, "codigo", SECRETO);
    let bytes = a.registry.save_bytes().unwrap();
    assert!(
        !bytes
            .windows(SECRETO.len())
            .any(|w| w == SECRETO.as_bytes()),
        "el secreto está en la captura"
    );
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, form);
    assert_eq!(sonda(&mut b, "clave"), snap("", 0, None));
    assert_eq!(sonda(&mut b, "codigo"), snap("", 0, None));
}

// ------------------------------------------- K-L: componentes y filas

#[ui::component]
fn Direccion(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let c = nuevo(&nombre, "");
    let m = Rc::clone(&c);
    let id =
        ui::view!(ui => TextField { key: "calle", text: bind(m.texto), on_enter: action(m.sonda) });
    ubicar(&nombre, id);
    id
}

#[test]
fn k_componente_repetido() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let _ = ui::view!(ui => Column {
            key: "cliente",
            Direccion { key: "envio", nombre: { "envio".to_string() } }
            Direccion { key: "factura", nombre: { "factura".to_string() } }
        });
    };
    for modo in MODOS {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "envio", "San Martín 123");
        veces(&mut a, "envio", EngineKey::ArrowLeft, false, 4);
        escribir(&mut a, "factura", "Belgrano 9");
        let mut b = arrancar(Some(guardar(a, modo)), None, form);
        assert_eq!(sonda(&mut b, "envio"), snap("San Martín 123", 10, None));
        assert_eq!(sonda(&mut b, "factura"), snap("Belgrano 9", 10, None));
    }
}

#[derive(Clone, PartialEq)]
struct Linea {
    id: i64,
    nombre: String,
}

fn lineas(lista: &str, ids: &[i64]) -> Signal<Vec<Linea>> {
    Signal::new(
        ids.iter()
            .map(|id| Linea {
                id: *id,
                nombre: format!("{lista}/{id}"),
            })
            .collect(),
    )
}

#[test]
fn l_editor_en_fila_de_lista() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let (pedidos, reservas) = (lineas("p", &[125, 7]), lineas("r", &[125]));
        let _ = ui::view!(ui => Column {
            key: "lineas",
            for linea in pedidos, key = linea.id {
                Direccion { key: "fila", nombre: { linea.nombre.clone() } }
            }
            for linea in reservas, key = linea.id {
                Direccion { key: "fila", nombre: { linea.nombre.clone() } }
            }
        });
    };
    for modo in MODOS {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "p/125", "dos cajas");
        escribir(&mut a, "p/7", "una");
        let mut b = arrancar(Some(guardar(a, modo)), None, form);
        assert_eq!(sonda(&mut b, "p/125"), snap("dos cajas", 9, None));
        assert_eq!(sonda(&mut b, "p/7"), snap("una", 3, None));
        assert_eq!(sonda(&mut b, "r/125"), snap("", 0, None), "lista hermana");
    }
}

// ------------------------------------------------ M-N: páginas

fn paginas() -> Navigator {
    let nav = Navigator::new();
    for ruta in ["clientes", "editar"] {
        nav.route(ruta, move |ui, _| {
            montar(ui, ruta, Editor::CampoBind, "");
        });
    }
    nav.start("clientes");
    nav
}

#[test]
fn m_n_pagina_cubierta_y_pendiente() {
    let _l = lock();
    for modo in MODOS {
        let nav = paginas();
        let mut a = arrancar(None, Some(nav.clone()), |_| {});
        escribir(&mut a, "clientes", "Gómez");
        veces(&mut a, "clientes", EngineKey::ArrowLeft, false, 2);
        nav.push("editar");
        a.frames(2);
        escribir(&mut a, "editar", "Pérez");
        let nav = paginas();
        let mut b = arrancar(Some(guardar(a, modo)), Some(nav.clone()), |_| {});
        assert_eq!(nav.current().as_deref(), Some("editar"));
        assert!(
            CAMPOS.with(|c| !c.borrow().contains_key("clientes")),
            "la página cubierta no se monta"
        );
        assert_eq!(sonda(&mut b, "editar"), snap("Pérez", 5, None), "{modo:?}");
        assert!(nav.pop());
        b.frames(2);
        assert_eq!(
            sonda(&mut b, "clientes"),
            snap("Gómez", 3, None),
            "{modo:?}"
        );
    }
}

// ------------------------------------------------- dos procesos

const PASO: &str = "QA013G_PASO";
const ARCHIVO: &str = "QA013G_ARCHIVO";

/// Un editor de [`montar`] en su propio scope: dos `view!` del mismo scope con
/// la misma `key` son ambiguos y no se restaura ninguno.
#[ui::component]
fn Caja(ui: &mut UiContext<'_>, nombre: String, area: bool) -> WidgetId {
    let editor = if area {
        Editor::Area
    } else {
        Editor::CampoBind
    };
    montar(ui, &nombre, editor, "");
    campo(&nombre).1
}

fn formulario_procesos(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Column {
        key: "formulario",
        Caja { key: "nombre", nombre: { "nombre".to_string() }, area: false }
        Caja { key: "notas", nombre: { "notas".to_string() }, area: true }
    });
}

/// Mitad de [`dos_procesos`]; solo corre cuando la lanza esa prueba.
#[test]
#[ignore = "lo lanza dos_procesos en un proceso propio"]
fn proceso_hijo() {
    let archivo = std::env::var(ARCHIVO).unwrap();
    match std::env::var(PASO).unwrap().as_str() {
        "captura" => {
            let mut a = arrancar(None, None, formulario_procesos);
            escribir(&mut a, "nombre", "José");
            veces(&mut a, "nombre", EngineKey::ArrowLeft, false, 2);
            escribir(&mut a, "notas", "línea 1\nlínea 2");
            veces(&mut a, "notas", EngineKey::ArrowLeft, true, 3);
            std::fs::write(&archivo, a.registry.save_bytes().unwrap()).unwrap();
        }
        "restaura" => {
            let bytes = std::fs::read(&archivo).unwrap();
            let mut b = arrancar(Some(Carga::Bytes(bytes)), None, formulario_procesos);
            assert_eq!(sonda(&mut b, "nombre"), snap("José", 2, None));
            assert_eq!(
                sonda(&mut b, "notas"),
                snap("línea 1\nlínea 2", 12, Some((15, 12)))
            );
            assert_eq!(campo("nombre").0.cambios.get(), 0);
        }
        paso => panic!("paso desconocido {paso}"),
    }
}

#[test]
fn dos_procesos() {
    let archivo = std::env::temp_dir().join(format!("qa013g-{}.nrs", std::process::id()));
    for paso in ["captura", "restaura"] {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "proceso_hijo", "--ignored", "--test-threads=1"])
            .env(PASO, paso)
            .env(ARCHIVO, &archivo)
            .status()
            .unwrap();
        assert!(status.success(), "falló el proceso de {paso}");
    }
    let _ = std::fs::remove_file(&archivo);
}

// ======================================================================
// §21: pruebas host obligatorias de 013-G. Cada una se ejecuta con la
// captura en memoria y con bytes salvo que diga otra cosa.
// ======================================================================

/// Veces que `texto` aparece en `bytes`.
fn contar(bytes: &[u8], texto: &str) -> usize {
    bytes
        .windows(texto.len())
        .filter(|w| *w == texto.as_bytes())
        .count()
}

fn bytes_de(g: &Gen) -> Vec<u8> {
    g.registry.save_bytes().unwrap()
}

/// Recalcula longitud y CRC-32/ISO-HDLC de una captura modificada a mano.
fn resellar(bytes: &mut [u8]) {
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

/// Texto confirmado por el IME de una vez, como lo haría un teclado del
/// sistema; después el editor pierde el foco.
fn confirmar(g: &mut Gen, nombre: &str, texto: &str) {
    let (_, id) = campo(nombre);
    g.tree.set_focus(Some(id));
    g.tree.dispatch_ime(&ImeEvent::Enabled);
    assert!(g.tree.dispatch_ime(&ImeEvent::Commit(texto.into())));
    g.tree.set_focus(None);
    g.frame();
}

/// El mismo escenario en memoria y en bytes: `preparar` escribe en la primera
/// generación y `comprobar` mira la segunda.
fn ida_y_vuelta(form: Form, preparar: impl Fn(&mut Gen), comprobar: impl Fn(&mut Gen, Modo)) {
    for modo in MODOS {
        let mut a = arrancar(None, None, form);
        preparar(&mut a);
        let mut b = arrancar(Some(guardar(a, modo)), None, form);
        comprobar(&mut b, modo);
    }
}

fn campo_e(ui: &mut UiContext<'_>) {
    montar(ui, "e", Editor::Campo, "");
}
fn campo_bind_e(ui: &mut UiContext<'_>) {
    montar(ui, "e", Editor::CampoBind, "");
}
fn area_e(ui: &mut UiContext<'_>) {
    montar(ui, "e", Editor::Area, "");
}
fn area_bind_e(ui: &mut UiContext<'_>) {
    montar(ui, "e", Editor::AreaBind, "");
}

const EDITORES: [(Editor, Form); 4] = [
    (Editor::Campo, campo_e),
    (Editor::CampoBind, campo_bind_e),
    (Editor::Area, area_e),
    (Editor::AreaBind, area_bind_e),
];

/// Texto, cursor y selección dirigida de un editor de cada tipo.
fn editor_completo(editor: Editor) {
    let form = EDITORES.iter().find(|(e, _)| *e == editor).unwrap().1;
    ida_y_vuelta(
        form,
        |a| {
            escribir(a, "e", "Pérez");
            veces(a, "e", EngineKey::ArrowLeft, true, 2);
        },
        |b, modo| {
            let esperado = snap("Pérez", 3, Some((5, 3)));
            assert_eq!(sonda(b, "e"), esperado, "{editor:?} {modo:?}");
            let (c, _) = campo("e");
            assert_eq!(c.cambios.get(), 0, "{editor:?} {modo:?}");
            if matches!(editor, Editor::CampoBind | Editor::AreaBind) {
                assert_eq!(c.texto.get(), "Pérez");
            }
        },
    );
}

#[test]
fn t01_text_field_sin_bind() {
    let _l = lock();
    editor_completo(Editor::Campo);
}

#[test]
fn t02_text_field_con_bind() {
    let _l = lock();
    editor_completo(Editor::CampoBind);
}

#[test]
fn t03_text_area_sin_bind() {
    let _l = lock();
    editor_completo(Editor::Area);
}

#[test]
fn t04_text_area_con_bind() {
    let _l = lock();
    editor_completo(Editor::AreaBind);
}

/// Vacío sin tocar y vacío porque el usuario borró el valor del modelo: el
/// segundo es un borrador y gana a un modelo que no cambió.
#[test]
fn t05_texto_vacio() {
    let _l = lock();
    ida_y_vuelta(
        campo_bind_e,
        |_| {},
        |b, _| {
            assert_eq!(sonda(b, "e"), snap("", 0, None));
        },
    );
    fn con_modelo(ui: &mut UiContext<'_>) {
        montar(ui, "e", Editor::CampoBind, "abc");
    }
    ida_y_vuelta(
        con_modelo,
        |a| veces(a, "e", EngineKey::Backspace, false, 3),
        |b, modo| {
            assert_eq!(sonda(b, "e"), snap("", 0, None), "{modo:?}");
            assert_eq!(campo("e").0.texto.get(), "", "{modo:?}");
        },
    );
}

#[test]
fn t06_texto_unicode() {
    let _l = lock();
    // Acento combinado, bandera (dos escalares), emoji con ZWJ, CJK, RTL.
    let texto = "José e\u{301} 🇦🇷 👩‍💻 日本語 مرحبا";
    for (editor, form) in EDITORES {
        for modo in MODOS {
            let mut a = arrancar(None, None, form);
            escribir(&mut a, "e", texto);
            veces(&mut a, "e", EngineKey::ArrowLeft, false, 9);
            veces(&mut a, "e", EngineKey::ArrowLeft, true, 3);
            let visto = sonda(&mut a, "e");
            assert_eq!(visto.text, texto);
            let mut b = arrancar(Some(guardar(a, modo)), None, form);
            assert_eq!(sonda(&mut b, "e"), visto, "{editor:?} {modo:?}");
        }
    }
}

#[test]
fn t07_texto_multilinea() {
    let _l = lock();
    let texto = "línea 1\nlínea 2\n\nfin 🇦🇷";
    for form in [area_e as Form, area_bind_e] {
        ida_y_vuelta(
            form,
            |a| {
                escribir(a, "e", texto);
                veces(a, "e", EngineKey::ArrowUp, false, 2);
                veces(a, "e", EngineKey::ArrowRight, true, 2);
            },
            |b, modo| {
                let visto = sonda(b, "e");
                assert_eq!(visto.text, texto, "{modo:?}");
                assert!(visto.selection.is_some(), "{modo:?}");
            },
        );
    }
    // Y el estado exacto, comparado con el de la primera generación.
    for modo in MODOS {
        let mut a = arrancar(None, None, area_e);
        escribir(&mut a, "e", texto);
        veces(&mut a, "e", EngineKey::ArrowUp, false, 2);
        let visto = sonda(&mut a, "e");
        let mut b = arrancar(Some(guardar(a, modo)), None, area_e);
        assert_eq!(sonda(&mut b, "e"), visto, "{modo:?}");
    }
}

#[test]
fn t08_cursor_inicial() {
    let _l = lock();
    ida_y_vuelta(
        campo_e,
        |a| {
            escribir(a, "e", "abc");
            veces(a, "e", EngineKey::ArrowLeft, false, 3);
        },
        |b, _| assert_eq!(sonda(b, "e"), snap("abc", 0, None)),
    );
}

#[test]
fn t09_cursor_final() {
    let _l = lock();
    ida_y_vuelta(
        area_e,
        |a| escribir(a, "e", "abc\ndef"),
        |b, _| assert_eq!(sonda(b, "e"), snap("abc\ndef", 7, None)),
    );
}

#[test]
fn t10_cursor_intermedio() {
    let _l = lock();
    for (editor, _) in EDITORES {
        MODOS
            .into_iter()
            .for_each(|modo| cursor_intermedio(editor, modo));
    }
}

#[test]
fn t11_seleccion_completa() {
    let _l = lock();
    ida_y_vuelta(
        campo_bind_e,
        |a| {
            escribir(a, "e", "ñandú");
            veces(a, "e", EngineKey::ArrowLeft, true, 5);
        },
        |b, _| assert_eq!(sonda(b, "e"), snap("ñandú", 0, Some((5, 0)))),
    );
}

#[test]
fn t12_seleccion_parcial() {
    let _l = lock();
    ida_y_vuelta(
        area_bind_e,
        |a| {
            escribir(a, "e", "café ñandú");
            veces(a, "e", EngineKey::ArrowLeft, false, 10);
            veces(a, "e", EngineKey::ArrowRight, false, 2);
            veces(a, "e", EngineKey::ArrowRight, true, 3);
        },
        |b, _| assert_eq!(sonda(b, "e"), snap("café ñandú", 5, Some((2, 5)))),
    );
}

#[test]
fn t13_seleccion_invertida() {
    let _l = lock();
    ida_y_vuelta(
        campo_e,
        |a| {
            escribir(a, "e", "café ñandú");
            veces(a, "e", EngineKey::ArrowLeft, true, 3);
        },
        |b, _| assert_eq!(sonda(b, "e"), snap("café ñandú", 7, Some((10, 7)))),
    );
}

/// Un cursor fuera del texto que viaja invalida la captura entera: no se
/// recorta ni se aplica a medias.
#[test]
fn t14_seleccion_invalida() {
    let _l = lock();
    let mut a = arrancar(None, None, campo_e);
    escribir(&mut a, "e", "abc");
    let mut bytes = bytes_de(&a);
    drop(a);
    assert_eq!(bytes[3], b'3', "con editores la captura es NRS3");
    // La entrada es la única: termina en ancla 3 y cursor 3.
    assert_eq!(bytes[bytes.len() - 2..], [3, 3]);
    let ultimo = bytes.len() - 1;
    bytes[ultimo] = 9;
    resellar(&mut bytes);
    let registry = RestorationRegistry::new(config());
    assert!(registry.load_bytes(&bytes).is_err());
    let mut b = iniciar(registry, true, None, campo_e);
    assert_eq!(sonda(&mut b, "e"), snap("", 0, None));
    // El cursor sigue el texto aunque el modelo sea más corto que antes.
    bytes[ultimo] = 3;
    resellar(&mut bytes);
    let mut c = arrancar(Some(Carga::Bytes(bytes)), None, campo_e);
    assert_eq!(sonda(&mut c, "e"), snap("abc", 3, None));
}

fn modelo(inicial: &'static str) -> impl for<'a> Fn(&mut UiContext<'a>) + Copy {
    move |ui| {
        montar(ui, "e", Editor::CampoBind, inicial);
    }
}

/// Borrador `Anabel` escrito sobre el modelo `Ana`, cursor tras `Ana`.
fn borrador_sobre_ana() -> Vec<u8> {
    let mut a = arrancar(None, None, modelo("Ana"));
    escribir(&mut a, "e", "bel");
    veces(&mut a, "e", EngineKey::ArrowLeft, false, 3);
    bytes_de(&a)
}

#[test]
fn t15_borrador_sobre_modelo_sin_cambios() {
    let _l = lock();
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, modelo("Ana"));
    assert_eq!(sonda(&mut b, "e"), snap("Anabel", 3, None));
    assert_eq!(campo("e").0.texto.get(), "Anabel");
    assert_eq!(b.registry.stats().conflicts, 0);
}

/// El modelo cambió fuera (otro dispositivo, el servidor): se queda el modelo,
/// sin cursor viejo, y el conflicto se cuenta.
#[test]
fn t16_modelo_actualizado() {
    let _l = lock();
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, modelo("Beatriz"));
    let visto = sonda(&mut b, "e");
    assert_eq!(visto.text, "Beatriz");
    assert_eq!(campo("e").0.texto.get(), "Beatriz");
    assert_eq!(campo("e").0.cambios.get(), 0);
    assert_eq!(b.registry.stats().conflicts, 1);
}

#[test]
fn t17_modelo_que_ya_contiene_el_borrador() {
    let _l = lock();
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, modelo("Anabel"));
    assert_eq!(sonda(&mut b, "e"), snap("Anabel", 3, None));
    let stats = b.registry.stats();
    assert_eq!((stats.conflicts, stats.stale), (0, 0));
    assert_eq!(campo("e").0.cambios.get(), 0);
}

thread_local! {
    static ESPERA: RefCell<Option<restore::Hold>> = const { RefCell::new(None) };
}

/// Formulario cuyo modelo llega más tarde: retiene los editores.
fn asincrono(ui: &mut UiContext<'_>) {
    ESPERA.with(|e| *e.borrow_mut() = Some(restore::hold(ui)));
    montar(ui, "e", Editor::CampoBind, "");
}

fn soltar() {
    ESPERA.with(|e| e.borrow_mut().take());
}

/// Lo que el usuario escribe antes de que llegue el modelo manda.
#[test]
fn t18_edicion_manual_posterior_al_montaje() {
    let _l = lock();
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, asincrono);
    campo("e").0.texto.set("Ana".into());
    b.frame();
    escribir(&mut b, "e", "!");
    soltar();
    b.frames(2);
    assert_eq!(sonda(&mut b, "e"), snap("Ana!", 4, None));
    assert_eq!(b.registry.stats().superseded, 1);
}

#[test]
fn t19_respuesta_asincrona_simulada() {
    let _l = lock();
    // La misma respuesta, el borrador ya guardado y otra distinta.
    for (respuesta, texto, conflicto) in [
        ("Ana", "Anabel", 0),
        ("Anabel", "Anabel", 0),
        ("Beatriz", "Beatriz", 1),
    ] {
        let bytes = borrador_sobre_ana();
        let mut b = arrancar(Some(Carga::Bytes(bytes)), None, asincrono);
        assert_eq!(sonda(&mut b, "e").text, "", "aún sin modelo");
        assert!(b.registry.stats().held >= 1);
        b.frames(3);
        campo("e").0.texto.set(respuesta.into());
        b.frame();
        // El `bind` ya notificó la respuesta (`set_value`, comportamiento
        // previo); restaurar no añade más.
        let antes = campo("e").0.cambios.get();
        soltar();
        b.frames(2);
        assert_eq!(sonda(&mut b, "e").text, texto, "{respuesta}");
        assert_eq!(b.registry.stats().conflicts, conflicto, "{respuesta}");
        assert_eq!(campo("e").0.cambios.get(), antes, "{respuesta}");
    }
    // Error de carga: la app conserva el Hold y el borrador sigue en las
    // capturas; el reintento lo aplica.
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, asincrono);
    b.frames(5);
    let otra = bytes_de(&b);
    assert_eq!(contar(&otra, "Anabel"), 1);
    campo("e").0.texto.set("Ana".into());
    b.frame();
    soltar();
    b.frames(2);
    assert_eq!(sonda(&mut b, "e"), snap("Anabel", 3, None));
    // Llega otro registro: la app descarta los borradores retenidos.
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, asincrono);
    campo("e").0.texto.set("Ana".into());
    b.frame();
    ESPERA.with(|e| e.borrow_mut().take().unwrap().discard());
    b.frames(2);
    assert_eq!(sonda(&mut b, "e").text, "Ana");
    assert_eq!(contar(&bytes_de(&b), "Anabel"), 0);
}

/// Sin modelo todavía, el borrador pasa intacto a la captura siguiente.
#[test]
fn t20_modelo_todavia_desconocido() {
    let _l = lock();
    let bytes = borrador_sobre_ana();
    let b = arrancar(Some(Carga::Bytes(bytes)), None, asincrono);
    let otra = bytes_de(&b);
    soltar();
    drop(b);
    let mut c = arrancar(Some(Carga::Bytes(otra)), None, modelo("Ana"));
    assert_eq!(sonda(&mut c, "e"), snap("Anabel", 3, None));
    // Vacío no es desconocido: un modelo vacío que llega es un modelo
    // distinto de la base.
    let bytes = borrador_sobre_ana();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, asincrono);
    b.frame();
    soltar();
    b.frames(2);
    assert_eq!(sonda(&mut b, "e").text, "");
    assert_eq!(b.registry.stats().conflicts, 1);
}

/// La señal se registra a mano y además la muestra un editor: el texto viaja
/// una vez, la señal se notifica una vez y el editor solo aporta el cursor.
#[test]
fn t21_registro_manual_y_automatico() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = montar(ui, "e", Editor::CampoBind, "");
        restore::value(ui, "nombre", &c.texto);
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "e", "José Pérez");
    veces(&mut a, "e", EngineKey::ArrowLeft, true, 5);
    let bytes = bytes_de(&a);
    assert_eq!(contar(&bytes, "José Pérez"), 1);
    drop(a);
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, form);
    let (c, _) = campo("e");
    assert_eq!(c.texto.version(), 1, "una sola notificación");
    assert_eq!(sonda(&mut b, "e"), snap("José Pérez", 5, Some((10, 5))));
    assert_eq!(c.cambios.get(), 0);
}

thread_local! {
    static COMPARTIDA: RefCell<Option<Signal<String>>> = const { RefCell::new(None) };
}

#[ui::component]
fn Compartido(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let texto = COMPARTIDA.with(|s| s.borrow().clone()).unwrap();
    let c = Rc::new(Campo {
        texto,
        cambios: Cell::new(0),
        sonda: RefCell::new(None),
        mirando: Cell::new(false),
    });
    CAMPOS.with(|m| m.borrow_mut().insert(nombre.clone(), (Rc::clone(&c), None)));
    let m = c;
    let id = ui::view!(ui => TextField {
        key: "e", text: bind(m.texto), on_enter: action(m.sonda), on_change: action(m.cambio)
    });
    ubicar(&nombre, id);
    id
}

/// Dos editores de la misma señal: cada uno conserva su cursor, el texto
/// viaja una vez.
#[test]
fn t22_senal_compartida() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        COMPARTIDA.with(|s| *s.borrow_mut() = Some(Signal::new(String::new())));
        let _ = ui::view!(ui => Column {
            key: "dos",
            Compartido { key: "uno", nombre: { "uno".to_string() } }
            Compartido { key: "otro", nombre: { "otro".to_string() } }
        });
    };
    for modo in MODOS {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "uno", "Belgrano 9");
        veces(&mut a, "otro", EngineKey::ArrowLeft, false, 2);
        let bytes = bytes_de(&a);
        assert_eq!(contar(&bytes, "Belgrano 9"), 1);
        let mut b = arrancar(Some(guardar(a, modo)), None, form);
        assert_eq!(
            sonda(&mut b, "uno"),
            snap("Belgrano 9", 10, None),
            "{modo:?}"
        );
        assert_eq!(
            sonda(&mut b, "otro"),
            snap("Belgrano 9", 8, None),
            "{modo:?}"
        );
        assert_eq!(campo("uno").0.texto.version(), 1, "{modo:?}");
        assert_eq!(
            campo("uno").0.cambios.get() + campo("otro").0.cambios.get(),
            0
        );
    }
}

fn sin_rastro(bytes: &[u8]) {
    for texto in [SECRETO, "QA013G_SECRETO"] {
        assert_eq!(contar(bytes, texto), 0, "el secreto está en la captura");
    }
}

#[test]
fn t23_campo_sensible() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = nuevo("e", "");
        let m = Rc::clone(&c);
        let id = ui::view!(ui => TextArea {
            key: "e", text: bind(m.texto), sensitive: true, on_enter: action(m.sonda)
        });
        ubicar("e", id);
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "e", SECRETO);
    veces(&mut a, "e", EngineKey::ArrowLeft, true, 2);
    let bytes = bytes_de(&a);
    sin_rastro(&bytes);
    assert!(
        a.registry.capture().unwrap().is_empty(),
        "ni cursor ni huella"
    );
    drop(a);
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, form);
    assert_eq!(sonda(&mut b, "e"), snap("", 0, None));
}

#[test]
fn t24_campo_secure() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = nuevo("e", "");
        let m = Rc::clone(&c);
        let id = ui::view!(ui => TextField {
            key: "e", text: bind(m.texto), secure: true, on_enter: action(m.sonda)
        });
        ubicar("e", id);
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "e", SECRETO);
    assert!(a.registry.capture().unwrap().is_empty());
    sin_rastro(&bytes_de(&a));
}

#[test]
fn t25_clon_de_senal_sensible() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = montar(ui, "e", Editor::AreaBind, "");
        let clon = c.texto.clone();
        clon.mark_sensitive();
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "e", SECRETO);
    assert!(a.registry.capture().unwrap().is_empty());
    sin_rastro(&bytes_de(&a));
}

#[test]
fn t26_sensibilidad_posterior() {
    let _l = lock();
    // Marcada después de escribir.
    let mut a = arrancar(None, None, campo_bind_e);
    escribir(&mut a, "e", SECRETO);
    campo("e").0.texto.mark_sensitive();
    assert!(a.registry.capture().unwrap().is_empty());
    sin_rastro(&bytes_de(&a));
    drop(a);
    // Sensible en la versión nueva de la app: lo guardado no se aplica.
    let mut a = arrancar(None, None, campo_bind_e);
    escribir(&mut a, "e", "QA013G_ANTES");
    let bytes = bytes_de(&a);
    drop(a);
    let nueva = |ui: &mut UiContext<'_>| {
        let c = nuevo("e", "");
        let m = Rc::clone(&c);
        let id = ui::view!(ui => TextField {
            key: "editor", text: bind(m.texto), sensitive: true, on_enter: action(m.sonda)
        });
        ubicar("e", id);
    };
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, nueva);
    assert_eq!(sonda(&mut b, "e"), snap("", 0, None));
    assert_eq!(campo("e").0.texto.get(), "");
    assert_eq!(contar(&bytes_de(&b), "QA013G_ANTES"), 0);
}

#[test]
fn t27_pagina_privada() {
    let _l = lock();
    let paginas = || {
        let nav = Navigator::new();
        nav.route("inicio", |ui, _| {
            montar(ui, "inicio", Editor::CampoBind, "");
        });
        nav.route("acceso", |ui, _| {
            montar(ui, "acceso", Editor::CampoBind, "");
        });
        nav.no_restore("acceso");
        nav.start("inicio");
        nav
    };
    let nav = paginas();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    escribir(&mut a, "inicio", "visible");
    nav.push("acceso");
    a.frames(2);
    escribir(&mut a, "acceso", "QA013G_PRIVADO");
    let bytes = bytes_de(&a);
    assert_eq!(contar(&bytes, "QA013G_PRIVADO"), 0);
    assert_eq!(contar(&bytes, "visible"), 1);
    drop(a);
    let nav = paginas();
    let mut b = arrancar(Some(Carga::Bytes(bytes)), Some(nav.clone()), |_| {});
    assert_eq!(nav.current().as_deref(), Some("inicio"));
    assert_eq!(sonda(&mut b, "inicio"), snap("visible", 7, None));
}

#[test]
fn t28_cambio_de_propietario() {
    let _l = lock();
    let mut a = arrancar(None, None, campo_bind_e);
    escribir(&mut a, "e", "QA013G_CUENTA1");
    let bytes = bytes_de(&a);
    // Cambio durante la sesión: nada de lo montado se guarda después.
    a.registry.change_owner("cuenta-2");
    assert_eq!(contar(&bytes_de(&a), "QA013G_CUENTA1"), 0);
    drop(a);
    // La captura de la cuenta 1 no llega a la cuenta 2.
    let registry = RestorationRegistry::new(Config::new("qa013g").owner("cuenta-2"));
    let _ = registry.load_bytes(&bytes);
    let mut b = iniciar(registry, true, None, campo_bind_e);
    assert_eq!(sonda(&mut b, "e"), snap("", 0, None));
    // Con un borrador retenido por un Hold, también se pierde.
    let mut b = arrancar(Some(Carga::Bytes(borrador_sobre_ana())), None, asincrono);
    b.registry.change_owner("cuenta-2");
    campo("e").0.texto.set("Ana".into());
    b.frame();
    soltar();
    b.frames(2);
    assert_eq!(sonda(&mut b, "e").text, "Ana");
}

fn lista_simple(ids: &'static [i64]) -> impl for<'a> Fn(&mut UiContext<'a>) + Copy {
    move |ui| {
        let pedidos = lineas("p", ids);
        let _ = ui::view!(ui => Column {
            key: "lineas",
            for linea in pedidos, key = linea.id {
                Direccion { key: "fila", nombre: { linea.nombre.clone() } }
            }
        });
    }
}

/// La fila conserva su borrador aunque cambie de posición; la que se borró no
/// lo deja en otra.
#[test]
fn t29_editor_dentro_de_lista() {
    let _l = lock();
    for modo in MODOS {
        let mut a = arrancar(None, None, lista_simple(&[1, 125, 7]));
        escribir(&mut a, "p/125", "dos cajas");
        escribir(&mut a, "p/1", "una");
        veces(&mut a, "p/1", EngineKey::ArrowLeft, false, 1);
        // Reordenada, sin la fila 7 y con una fila nueva.
        let mut b = arrancar(Some(guardar(a, modo)), None, lista_simple(&[9, 125, 1]));
        assert_eq!(
            sonda(&mut b, "p/125"),
            snap("dos cajas", 9, None),
            "{modo:?}"
        );
        assert_eq!(sonda(&mut b, "p/1"), snap("una", 2, None), "{modo:?}");
        assert_eq!(sonda(&mut b, "p/9"), snap("", 0, None), "{modo:?}");
    }
}

#[test]
fn t30_listas_hermanas() {
    // Toma el candado ella misma.
    l_editor_en_fila_de_lista();
}

#[test]
fn t31_componente_repetido() {
    // `k_componente_repetido` toma el candado ella misma.
    k_componente_repetido();
    let _l = lock();
    // Componentes anidados: la dirección dentro del cliente.
    let form = |ui: &mut UiContext<'_>| {
        let _ = ui::view!(ui => Column {
            key: "pedido",
            Cliente { key: "comprador", nombre: { "c".to_string() } }
            Cliente { key: "destinatario", nombre: { "d".to_string() } }
        });
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "c/envio", "Mitre 1");
    escribir(&mut a, "d/envio", "Mitre 2");
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, form);
    assert_eq!(sonda(&mut b, "c/envio").text, "Mitre 1");
    assert_eq!(sonda(&mut b, "d/envio").text, "Mitre 2");
    assert_eq!(sonda(&mut b, "c/factura").text, "");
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

fn clientes() -> Navigator {
    let nav = Navigator::new();
    nav.route("inicio", |ui, _| {
        montar(ui, "inicio", Editor::CampoBind, "");
    });
    nav.route("editar", |ui, cliente| {
        montar(ui, &format!("editar/{cliente}"), Editor::CampoBind, "");
    })
    // Solo identificadores numéricos (013-C).
    .restore_with("editar", |id| {
        id.parse::<u32>().ok().map(|id| id.to_string())
    });
    nav.start("inicio");
    nav
}

#[test]
fn t32_dos_paginas_de_la_misma_ruta() {
    let _l = lock();
    for modo in MODOS {
        let nav = clientes();
        let mut a = arrancar(None, Some(nav.clone()), |_| {});
        nav.push_with("editar", "154");
        a.frames(2);
        escribir(&mut a, "editar/154", "José");
        nav.push_with("editar", "155");
        a.frames(2);
        escribir(&mut a, "editar/155", "Ana");
        let nav = clientes();
        let mut b = arrancar(Some(guardar(a, modo)), Some(nav.clone()), |_| {});
        assert_eq!(
            sonda(&mut b, "editar/155"),
            snap("Ana", 3, None),
            "{modo:?}"
        );
        assert!(CAMPOS.with(|c| !c.borrow().contains_key("editar/154")));
        assert!(nav.pop());
        b.frames(2);
        assert_eq!(
            sonda(&mut b, "editar/154"),
            snap("José", 4, None),
            "{modo:?}"
        );
    }
}

#[test]
fn t33_pagina_pendiente() {
    // Toma el candado ella misma.
    m_n_pagina_cubierta_y_pendiente();
}

/// Una página cerrada (pop o replace) no deja su borrador para la siguiente
/// página de la misma ruta.
#[test]
fn t34_pagina_eliminada() {
    let _l = lock();
    for cerrar in ["pop", "replace"] {
        let nav = clientes();
        let mut a = arrancar(None, Some(nav.clone()), |_| {});
        nav.push_with("editar", "154");
        a.frames(2);
        escribir(&mut a, "editar/154", "QA013G_CERRADA");
        match cerrar {
            "pop" => assert!(nav.pop()),
            _ => nav.replace("inicio"),
        }
        a.frames(2);
        let bytes = bytes_de(&a);
        assert_eq!(contar(&bytes, "QA013G_CERRADA"), 0, "{cerrar}");
        drop(a);
        let nav = clientes();
        let mut b = arrancar(Some(Carga::Bytes(bytes)), Some(nav.clone()), |_| {});
        nav.push_with("editar", "154");
        b.frames(2);
        assert_eq!(sonda(&mut b, "editar/154"), snap("", 0, None), "{cerrar}");
    }
}

fn dos_cajas(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Column {
        key: "formulario",
        Caja { key: "nombre", nombre: { "nombre".to_string() }, area: false }
        Caja { key: "notas", nombre: { "notas".to_string() }, area: true }
    });
}

#[test]
fn t35_campo_eliminado() {
    let _l = lock();
    let sin_notas = |ui: &mut UiContext<'_>| {
        let _ = ui::view!(ui => Column {
            key: "formulario",
            Caja { key: "nombre", nombre: { "nombre".to_string() }, area: false }
        });
    };
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "José");
    escribir(&mut a, "notas", "QA013G_NOTAS");
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, sin_notas);
    assert_eq!(sonda(&mut b, "nombre"), snap("José", 4, None));
    // El borrador sin editor espera un tiempo acotado y no aparece en otro.
    b.frames(3);
    let mut c = arrancar(Some(guardar(b, Modo::Bytes)), None, dos_cajas);
    assert_eq!(sonda(&mut c, "notas").text, "QA013G_NOTAS");
}

#[test]
fn t36_campo_renombrado() {
    let _l = lock();
    let renombrado = |ui: &mut UiContext<'_>| {
        let _ = ui::view!(ui => Column {
            key: "formulario",
            Caja { key: "apellido", nombre: { "nombre".to_string() }, area: false }
            Caja { key: "notas", nombre: { "notas".to_string() }, area: true }
        });
    };
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "QA013G_NOMBRE");
    escribir(&mut a, "notas", "n");
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, renombrado);
    assert_eq!(sonda(&mut b, "nombre").text, "", "otra identidad");
    assert_eq!(sonda(&mut b, "notas").text, "n");
}

#[test]
fn t37_cambio_de_tipo_de_editor() {
    let _l = lock();
    let cambiado = |ui: &mut UiContext<'_>| {
        let _ = ui::view!(ui => Column {
            key: "formulario",
            Caja { key: "nombre", nombre: { "nombre".to_string() }, area: true }
            Caja { key: "notas", nombre: { "notas".to_string() }, area: false }
        });
    };
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "uno");
    escribir(&mut a, "notas", "dos");
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, cambiado);
    assert_eq!(sonda(&mut b, "nombre").text, "");
    assert_eq!(sonda(&mut b, "notas").text, "");
    assert_eq!(b.registry.stats().incompatible, 2);
}

/// Solo viaja el texto confirmado: la composición en curso no se guarda ni se
/// confirma.
#[test]
fn t38_captura_durante_composicion() {
    let _l = lock();
    for form in [campo_bind_e as Form, area_e] {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "e", "ab");
        let (c, id) = campo("e");
        a.tree.set_focus(Some(id));
        a.tree.dispatch_ime(&ImeEvent::Enabled);
        a.tree.dispatch_ime(&ImeEvent::Preedit {
            text: "QA013GPREEDIT".into(),
            cursor: Some((13, 13)),
        });
        a.frame();
        let bytes = bytes_de(&a);
        assert_eq!(contar(&bytes, "QA013GPREEDIT"), 0);
        assert_eq!(c.cambios.get(), 2, "solo las dos teclas");
        drop(a);
        let mut b = arrancar(Some(Carga::Bytes(bytes)), None, form);
        assert_eq!(sonda(&mut b, "e"), snap("ab", 2, None));
        assert_eq!(b.tree.ime_composition_owner(), None);
    }
}

#[test]
fn t39_recuperacion_sin_foco() {
    let _l = lock();
    ida_y_vuelta(
        campo_bind_e,
        |a| {
            escribir(a, "e", "abc");
            let (_, id) = campo("e");
            a.tree.set_focus(Some(id));
        },
        |b, _| {
            assert_eq!(b.tree.focused(), None);
            assert_eq!(sonda(b, "e").text, "abc");
        },
    );
}

#[test]
fn t40_recuperacion_sin_teclado() {
    let _l = lock();
    ida_y_vuelta(
        area_bind_e,
        |a| confirmar(a, "e", "por IME"),
        |b, _| {
            assert_eq!(b.tree.ime_active(), None);
            assert_eq!(b.tree.ime_composition_owner(), None);
            assert_eq!(sonda(b, "e").text, "por IME");
        },
    );
}

/// Más que el límite de texto: el editor entero queda fuera, sin recortar, y
/// el resto de la captura sigue.
#[test]
fn t41_campo_demasiado_grande() {
    let _l = lock();
    let grande = "x".repeat(8 * 1024 + 1);
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "José");
    confirmar(&mut a, "notas", &grande);
    let bytes = bytes_de(&a);
    assert_eq!(contar(&bytes, "xxxxxxxx"), 0, "sin texto parcial");
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, dos_cajas);
    assert_eq!(sonda(&mut b, "notas"), snap("", 0, None));
    assert_eq!(sonda(&mut b, "nombre").text, "José");
}

/// Presupuesto total agotado: entran los editores que caben, cada uno entero.
#[test]
fn t42_presupuesto_agotado() {
    let _l = lock();
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "José");
    confirmar(&mut a, "notas", &"n".repeat(2000));
    let completa = bytes_de(&a);
    let limits = restore::Limits::default().total(completa.len() - 1);
    let recortada = a.registry.capture_within(&limits).unwrap();
    assert_eq!(recortada.len(), 1, "un editor entero, el otro fuera");
    let mut b = arrancar(Some(Carga::Memoria(recortada)), None, dos_cajas);
    assert_eq!(sonda(&mut b, "nombre"), snap("José", 4, None));
    assert_eq!(sonda(&mut b, "notas").text, "");
}

/// Capturar dos veces da los mismos bytes, y una generación restaurada que no
/// cambió nada vuelve a escribir la misma captura.
#[test]
fn t43_captura_repetida() {
    let _l = lock();
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "José");
    escribir(&mut a, "notas", "línea\nfin");
    veces(&mut a, "notas", EngineKey::ArrowLeft, true, 2);
    let primera = bytes_de(&a);
    assert_eq!(bytes_de(&a), primera);
    drop(a);
    let b = arrancar(Some(Carga::Bytes(primera.clone())), None, dos_cajas);
    assert_eq!(bytes_de(&b), primera);
}

/// La página se cierra mientras su editor espera al modelo.
#[test]
fn t44_desmontaje_durante_restauracion() {
    let _l = lock();
    let paginas = || {
        let nav = Navigator::new();
        nav.route("inicio", |ui, _| {
            montar(ui, "inicio", Editor::CampoBind, "");
        });
        nav.route("editar", |ui, _| asincrono(ui));
        nav.start("inicio");
        nav
    };
    let nav = paginas();
    let mut a = arrancar(None, Some(nav.clone()), |_| {});
    nav.push("editar");
    a.frames(2);
    soltar();
    escribir(&mut a, "e", "QA013G_DESMONTADO");
    let nav = paginas();
    let mut b = arrancar(Some(guardar(a, Modo::Bytes)), Some(nav.clone()), |_| {});
    assert_eq!(sonda(&mut b, "e").text, "");
    nav.replace("inicio");
    b.frames(2);
    soltar();
    b.frames(2);
    assert_eq!(contar(&bytes_de(&b), "QA013G_DESMONTADO"), 0);
}

/// Restaurar no pasa por `on_change`, validadores ni `on_submit`.
#[test]
fn t45_ausencia_de_on_change_accidental() {
    let _l = lock();
    thread_local! {
        static VALIDADOR: Cell<u32> = const { Cell::new(0) };
        static CAMBIOS: Cell<u32> = const { Cell::new(0) };
        static ENVIOS: Cell<u32> = const { Cell::new(0) };
    }
    let contar = |c: &'static std::thread::LocalKey<Cell<u32>>| c.with(|n| n.set(n.get() + 1));
    let form = move |ui: &mut UiContext<'_>| {
        montar(ui, "e", Editor::CampoBind, "");
        let s = nuevo("manual", "");
        let manual = ui
            .text_field()
            .value("")
            .validator(move |_| {
                contar(&VALIDADOR);
                true
            })
            .on_change(move |_| contar(&CAMBIOS))
            .on_submit(move |_| contar(&ENVIOS))
            .on_enter(move |_, v| s.sonda(v))
            .restore("manual")
            .mount()
            .unwrap();
        ubicar("manual", manual.id());
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "e", "abc");
    escribir(&mut a, "manual", "xyz");
    assert!(CAMBIOS.with(Cell::get) > 0, "escribir sí notifica");
    let carga = guardar(a, Modo::Bytes);
    // Línea base: lo que hace montar el formulario sin nada que restaurar.
    let reiniciar = || [&VALIDADOR, &CAMBIOS, &ENVIOS].map(|c| c.with(|n| n.set(0)));
    reiniciar();
    drop(arrancar(None, None, form));
    let al_montar = VALIDADOR.with(Cell::get);
    assert_eq!((CAMBIOS.with(Cell::get), ENVIOS.with(Cell::get)), (0, 0));
    reiniciar();
    let mut b = arrancar(Some(carga), None, form);
    b.frames(5);
    assert_eq!(sonda(&mut b, "e").text, "abc");
    assert_eq!(sonda(&mut b, "manual").text, "xyz");
    assert_eq!(campo("e").0.cambios.get(), 0);
    assert_eq!(campo("e").0.texto.version(), 1);
    assert_eq!(CAMBIOS.with(Cell::get), 0, "on_change");
    assert_eq!(ENVIOS.with(Cell::get), 0, "on_submit");
    // El validador es un predicado: se consulta una vez más para que `valid`
    // corresponda al texto restaurado, como al montar con `value(...)`.
    assert_eq!(VALIDADOR.with(Cell::get), al_montar + 1, "validador");
}

/// Una restauración es una sola escritura en la señal y ninguna en el editor
/// a través de su binding.
#[test]
fn t46_ausencia_de_notificaciones_duplicadas() {
    let _l = lock();
    for (_, form) in EDITORES {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "e", "abc");
        let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, form);
        b.frames(5);
        let (c, _) = campo("e");
        assert!(c.texto.version() <= 1);
        assert_eq!(c.cambios.get(), 0);
    }
}

#[test]
fn t47_aplicacion_sin_restauracion() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        montar(ui, "e", Editor::CampoBind, "");
        let manual = ui.text_field().value("").mount().unwrap();
        assert_eq!(
            restore::text_field(ui, "manual", &manual, None),
            restore::Registration::Disabled
        );
    };
    let registry = RestorationRegistry::new(config());
    let mut a = iniciar(registry.clone(), false, None, form);
    escribir(&mut a, "e", "abc");
    assert!(registry.capture().unwrap().is_empty());
    assert_eq!(sonda(&mut a, "e").text, "abc");
    // Restauración activa pero sin editores.
    let registry = RestorationRegistry::new(config().editors(false));
    let mut a = iniciar(registry.clone(), true, None, campo_bind_e);
    escribir(&mut a, "e", "abc");
    assert!(registry.capture().unwrap().is_empty());
}

/// Dos editores con la misma identidad: no se adivina cuál es cuál.
#[test]
fn t48_identidad_ambigua() {
    let _l = lock();
    let mut a = arrancar(None, None, |ui| {
        montar(ui, "uno", Editor::Campo, "");
    });
    escribir(&mut a, "uno", "QA013G_AMBIGUO");
    let bytes = bytes_de(&a);
    drop(a);
    let mut b = arrancar(Some(Carga::Bytes(bytes)), None, |ui| {
        montar(ui, "uno", Editor::Campo, "");
        montar(ui, "dos", Editor::Campo, "");
    });
    assert_eq!(sonda(&mut b, "uno").text, "");
    assert_eq!(sonda(&mut b, "dos").text, "");
    assert!(b.registry.stats().ambiguous >= 1);
    // Ninguno de los dos se guarda, y el valor ambiguo no pasa a otra
    // generación (misma política que `restore::value`).
    assert_eq!(contar(&bytes_de(&b), "QA013G_AMBIGUO"), 0);
    // Y montado a mano con un nombre propio de los valores, se rechaza.
    let mut c = arrancar(None, None, |ui| {
        let s = Signal::new(String::new());
        assert_eq!(
            restore::value(ui, "\u{1}editor", &s),
            restore::Registration::Rejected
        );
    });
    c.frame();
}

#[test]
fn t49_destruccion_de_generacion() {
    let _l = lock();
    let mut a = arrancar(None, None, dos_cajas);
    escribir(&mut a, "nombre", "José");
    let registry = a.registry.clone();
    drop(a);
    // La app cerró el registro al destruirse: no queda nada que guardar.
    assert!(registry.capture().is_none_or(|s| s.is_empty()));
    assert_eq!(registry.stats().active, 0);
}

/// El registro no mantiene vivos editores, señales ni closures de la app.
#[test]
fn t50_ausencia_de_fugas() {
    let _l = lock();
    for (editor, form) in EDITORES {
        let mut a = arrancar(None, None, form);
        escribir(&mut a, "e", "abc");
        let mut b = arrancar(Some(guardar(a, Modo::Bytes)), None, form);
        assert_eq!(sonda(&mut b, "e").text, "abc");
        let (c, _) = campo("e");
        let (debil, senal) = (Rc::downgrade(&c), c.texto.downgrade());
        drop(c);
        let registry = b.registry.clone();
        drop(b);
        olvidar_campos();
        assert!(debil.upgrade().is_none(), "{editor:?}: editor vivo");
        assert!(senal.upgrade().is_none(), "{editor:?}: señal viva");
        assert!(registry.capture().is_none_or(|s| s.is_empty()));
    }
}

// ------------------------------------------------- §18-§20: más casos

/// Tamaños de §18 con el límite de texto por omisión (8 KiB).
#[test]
fn tamanos_de_borrador() {
    let _l = lock();
    tamanos(&[
        (100, true),
        (1024, true),
        (8 * 1024 - 64, true),
        (8 * 1024 + 1, false),
        (1 << 20, false),
    ]);
}

/// 10 MiB: casi todo el tiempo es del editor del motor al insertar y maquetar
/// el texto, no del registro (ver `RENDIMIENTO.md`).
#[test]
fn borrador_de_diez_mib() {
    let _l = lock();
    tamanos(&[(10 << 20, false)]);
}

fn tamanos(casos: &[(usize, bool)]) {
    for &(len, viaja) in casos {
        let texto = "a".repeat(len);
        let mut a = arrancar(None, None, area_e);
        confirmar(&mut a, "e", &texto);
        let limites = restore::Limits::default();
        let snapshot = a.registry.capture_within(&limites).unwrap();
        assert_eq!(snapshot.len(), usize::from(viaja), "{len}");
        assert_eq!(a.registry.stats().oversized, usize::from(!viaja), "{len}");
        let bytes = bytes_de(&a);
        assert!(
            bytes.len() < len.min(8 * 1024) + 256,
            "{len}: {}",
            bytes.len()
        );
        let mut b = arrancar(Some(Carga::Bytes(bytes)), None, area_e);
        let visto = sonda(&mut b, "e");
        if viaja {
            assert_eq!(visto.text.len(), len);
        } else {
            assert_eq!(visto, snap("", 0, None), "{len}");
        }
    }
}

/// Cien generaciones seguidas, en bytes, sin acumular estado.
#[test]
fn cien_generaciones() {
    let _l = lock();
    let mut carga = None;
    for vuelta in 0..100 {
        let mut g = arrancar(carga.take(), None, campo_bind_e);
        assert_eq!(sonda(&mut g, "e").caret, vuelta);
        escribir(&mut g, "e", "a");
        let stats = g.registry.stats();
        assert!(
            stats.active <= 1 && stats.pending == 0,
            "{vuelta}: {stats:?}"
        );
        carga = Some(guardar(g, Modo::Bytes));
    }
    let mut g = arrancar(carga, None, campo_bind_e);
    assert_eq!(sonda(&mut g, "e"), snap(&"a".repeat(100), 100, None));
}

/// Montaje manual con el builder y con `restore::text_area`.
#[test]
fn montaje_manual() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = nuevo("e", "");
        let m = Rc::clone(&c);
        let campo = ui
            .text_field()
            .value("")
            .restore("nombre")
            .on_enter(move |_, s| m.sonda(s))
            .mount()
            .unwrap();
        ubicar("e", campo.id());
        let c = nuevo("a", "");
        let m = Rc::clone(&c);
        let area = ui
            .text_area()
            .value("")
            .on_enter(move |_, s| m.sonda(s))
            .mount()
            .unwrap();
        ubicar("a", area.id());
        assert_eq!(
            restore::text_area(ui, "notas", &area, None),
            restore::Registration::Registered
        );
    };
    ida_y_vuelta(
        form,
        |a| {
            escribir(a, "e", "José");
            escribir(a, "a", "uno\ndos");
            veces(a, "a", EngineKey::ArrowLeft, true, 3);
            assert_eq!(sonda(a, "e"), snap("José", 4, None));
        },
        |b, modo| {
            assert_eq!(sonda(b, "e"), snap("José", 4, None), "{modo:?}");
            assert_eq!(sonda(b, "a"), snap("uno\ndos", 4, Some((7, 4))), "{modo:?}");
        },
    );
}

/// `restore: false` deja fuera un editor de `view!`.
#[test]
fn exclusion_explicita() {
    let _l = lock();
    let form = |ui: &mut UiContext<'_>| {
        let c = nuevo("e", "");
        let m = Rc::clone(&c);
        let id = ui::view!(ui => TextField {
            key: "e", text: bind(m.texto), restore: false, on_enter: action(m.sonda)
        });
        ubicar("e", id);
    };
    let mut a = arrancar(None, None, form);
    escribir(&mut a, "e", "abc");
    assert!(a.registry.capture().unwrap().is_empty());
}
