//! P077: el teclado que cerró el usuario no se vuelve a abrir solo. `App`,
//! `view!`, `Navigator`, editores, foco y restauración reales del motor.
//!
//! `cerrar_a_mano` publica lo que informa Android cuando el usuario pulsa BACK:
//! el teclado estaba a la vista y deja de estarlo con la ventana enfocada. Aquí
//! «pide teclado» es `ime_active() == focused()`, la condición con la que el motor
//! lo abre; las decisiones de `App` se prueban en `engine`
//! (`app_keyboard_intent_tests.rs`). Textos sintéticos, sin red ni esperas.

#![allow(missing_docs)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Size;
use engine::tree::{WidgetId, WidgetTree};
use ui::UiContext;
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{Config, RestorationRegistry};

const VIEWPORT: [f32; 2] = [400.0, 600.0];
const TECLADO: f32 = 300.0;

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    static TEXTOS: RefCell<BTreeMap<&'static str, Signal<String>>> = RefCell::default();
    static IDS: RefCell<BTreeMap<&'static str, WidgetId>> = RefCell::default();
}

fn texto(nombre: &'static str, inicial: &str) -> Signal<String> {
    let signal = Signal::new(inicial.to_owned());
    TEXTOS.with(|t| t.borrow_mut().insert(nombre, signal.clone()));
    signal
}

fn valor(nombre: &str) -> Signal<String> {
    TEXTOS.with(|t| t.borrow()[nombre].clone())
}

fn anotar(nombre: &'static str, id: WidgetId) {
    IDS.with(|r| r.borrow_mut().insert(nombre, id));
}

fn id(nombre: &str) -> WidgetId {
    IDS.with(|r| *r.borrow().get(nombre).expect("sin anotar"))
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
}

impl Gen {
    fn nueva(
        config: Config,
        bytes: Option<&[u8]>,
        nav: Option<Navigator>,
        root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
    ) -> Self {
        let registry = RestorationRegistry::new(config);
        if let Some(bytes) = bytes {
            registry.load_bytes(bytes).unwrap();
        }
        IDS.with(|r| r.borrow_mut().clear());
        TEXTOS.with(|t| t.borrow_mut().clear());
        let app = App::new("QA").restoration(registry.clone());
        let app = match nav {
            Some(nav) => app.navigator(nav),
            None => app.root(root),
        };
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut g = Self {
            config,
            tree,
            registry,
        };
        g.frames(3);
        g
    }

    fn ficha(bytes: Option<&[u8]>) -> Self {
        Self::nueva(cuenta("cuenta-1"), bytes, None, ficha)
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            let _ = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
            let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
            let size = Size {
                width: VIEWPORT[0],
                height: VIEWPORT[1],
            };
            let root = self.tree.root().expect("raíz");
            if self.tree.needs_layout(size) && self.tree.compute_layout(root, size) {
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
    }

    fn teclado(&mut self, visible: bool) {
        self.tree
            .set_ime_keyboard_inset_for_test(if visible { TECLADO } else { 0.0 });
        self.tree.set_keyboard_visible_for_test(visible);
        self.frames(2);
    }

    /// Un toque en `nombre` y, si con ello pide teclado, Android lo muestra.
    fn tocar(&mut self, nombre: &str) {
        let id = id(nombre);
        self.tree.note_user_interaction();
        self.tree.set_focus(Some(id));
        self.tree.invoke_on_click_at(id, [20.0, 20.0]);
        self.frames(1);
        if self.pide_teclado() {
            self.teclado(true);
        }
    }

    fn pide_teclado(&self) -> bool {
        self.tree.focused().is_some() && self.tree.ime_active() == self.tree.focused()
    }

    /// Toque en `nombre`, teclado a la vista y BACK.
    fn cerrar_a_mano(&mut self, nombre: &str) {
        self.tocar(nombre);
        assert!(self.pide_teclado() && self.tree.keyboard_visible());
        self.teclado(false);
    }

    fn mover(&mut self, y: f32) {
        let _ = self.tree.set_scroll_offset(id("formulario"), [0.0, y]);
        self.frames(2);
        assert_eq!(self.y(), y);
    }

    fn y(&self) -> f32 {
        self.tree.scroll_offset(id("formulario"))[1]
    }

    fn escribir(&mut self, c: char) {
        let destino = self.tree.focused().expect("nada tiene el foco");
        self.tree.note_user_interaction();
        let info = KeyInfo {
            key: EngineKey::Character(c),
            text: Some(c),
            modifiers: KeyModifiers::default(),
        };
        assert!(self.tree.invoke_on_key(destino, &info));
        self.frames(1);
    }

    fn bytes(&self) -> Vec<u8> {
        self.registry.save_bytes().unwrap()
    }

    #[track_caller]
    fn sin_teclado(&self, foco: Option<&str>) {
        assert_eq!(self.tree.focused(), foco.map(id), "foco");
        assert_eq!(self.tree.ime_active(), None, "nadie pide teclado");
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

fn cuenta(nombre: &str) -> Config {
    Config::new("qa013i3").owner(nombre)
}

fn ficha(ui: &mut UiContext<'_>) {
    let nombre = texto("nombre", "Gómez");
    let ciudad = texto("ciudad", "Rosario");
    let codigo = texto("codigo", "");
    let notas = texto("notas", "Llamar antes de las 10.");
    let scroll = ui::view!(ui => Scroll {
        key: "formulario", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
        TextField { key: "nombre", text: bind(nombre) }
        TextField { key: "ciudad", text: bind(ciudad) }
        TextField { key: "codigo", text: bind(codigo), sensitive: true }
        Row { key: "a", height: 700, Text { key: "ta", text: "·" } }
        TextArea { key: "notas", text: bind(notas), height: 120 }
        Row { key: "b", height: 700, Text { key: "tb", text: "·" } }
        }
    });
    anotar("formulario", scroll);
    let columna = ui.tree().children(scroll)[0];
    for (nombre, i) in [("nombre", 0), ("ciudad", 1), ("codigo", 2), ("notas", 4)] {
        anotar(nombre, ui.tree().children(columna)[i]);
    }
}

fn paginas() -> Navigator {
    let nav = Navigator::new();
    nav.route("ficha", |ui, _| ficha(ui));
    nav.route("otra", |ui, _| {
        let buscar = texto("buscar", "");
        let columna = ui::view!(ui => Column { key: "otra",
            TextField { key: "buscar", text: bind(buscar) }
        });
        anotar("buscar", ui.tree().children(columna)[0]);
    });
    nav.start("ficha");
    nav
}

#[test]
fn u01_cerrar_a_mano_conserva_foco_y_texto() {
    let _l = lock();
    for campo in ["nombre", "notas"] {
        let mut g = Gen::ficha(None);
        let antes = valor(campo).get();
        g.cerrar_a_mano(campo);
        g.sin_teclado(Some(campo));
        g.frames(5);
        g.sin_teclado(Some(campo));
        assert_eq!(valor(campo).get(), antes);
    }
}

#[test]
fn u02_un_toque_lo_vuelve_a_pedir() {
    let _l = lock();
    for campo in ["nombre", "notas"] {
        let mut g = Gen::ficha(None);
        g.cerrar_a_mano(campo);
        g.tocar(campo);
        assert!(g.pide_teclado(), "{campo}");
    }
}

#[test]
fn u03_tras_recrear_un_toque_lo_abre_tambien_en_el_area() {
    let _l = lock();
    for campo in ["nombre", "notas"] {
        let mut a = Gen::ficha(None);
        a.cerrar_a_mano(campo);
        let bytes = a.bytes();
        drop(a);
        let mut b = Gen::ficha(Some(&bytes));
        b.sin_teclado(Some(campo));
        b.tocar(campo);
        assert!(b.pide_teclado(), "{campo}");
    }
}

#[test]
fn u04_recrear_con_el_teclado_abierto_lo_reabre() {
    let _l = lock();
    let mut a = Gen::ficha(None);
    a.tocar("nombre");
    let bytes = a.bytes();
    drop(a);
    let b = Gen::ficha(Some(&bytes));
    assert_eq!(b.tree.focused(), Some(id("nombre")));
    assert!(b.pide_teclado());
}

#[test]
fn u05_el_cierre_no_pasa_a_la_generacion_siguiente() {
    let _l = lock();
    let mut a = Gen::ficha(None);
    a.cerrar_a_mano("nombre");
    let bytes = a.bytes();
    drop(a);
    // Dos recreaciones: la segunda con el teclado que el usuario abrió.
    let mut b = Gen::ficha(Some(&bytes));
    b.tocar("nombre");
    let bytes = b.bytes();
    drop(b);
    let c = Gen::ficha(Some(&bytes));
    assert!(c.pide_teclado());
}

#[test]
fn u06_la_pagina_no_se_mueve_al_cerrarlo_ni_despues() {
    let _l = lock();
    let mut g = Gen::ficha(None);
    g.cerrar_a_mano("nombre");
    g.mover(300.0);
    for activa in [false, true] {
        g.tree.set_window_active_for_test(activa);
        g.frames(3);
        g.sin_teclado(Some("nombre"));
        assert_eq!(g.y(), 300.0);
    }
}

#[test]
fn u07_respuestas_del_servidor_no_lo_abren() {
    let _l = lock();
    let mut g = Gen::ficha(None);
    g.cerrar_a_mano("nombre");
    for (campo, nuevo) in [
        ("nombre", "Pérez"),
        ("ciudad", "Salta"),
        ("notas", "a\nb\nc"),
    ] {
        valor(campo).set(nuevo.into());
        g.frames(2);
    }
    g.sin_teclado(Some("nombre"));
    assert_eq!(valor("nombre").get(), "Pérez");
}

#[test]
fn u08_escribir_con_teclado_fisico_no_lo_abre() {
    let _l = lock();
    let mut g = Gen::ficha(None);
    g.cerrar_a_mano("nombre");
    let n = valor("nombre").get().chars().count();
    g.escribir('x');
    g.sin_teclado(Some("nombre"));
    assert_eq!(valor("nombre").get().chars().count(), n + 1);
}

#[test]
fn u09_otro_editor_lo_abre() {
    let _l = lock();
    let mut g = Gen::ficha(None);
    g.cerrar_a_mano("nombre");
    g.tocar("ciudad");
    assert!(g.pide_teclado() && g.tree.is_focused(id("ciudad")));
    g.cerrar_a_mano("notas");
    g.tree.set_focus(Some(id("nombre")));
    assert!(g.pide_teclado(), "un foco nuevo por código, también");
}

#[test]
fn u10_push_y_pop() {
    let _l = lock();
    let nav = paginas();
    let mut g = Gen::nueva(cuenta("cuenta-1"), None, Some(nav.clone()), |_| {});
    g.cerrar_a_mano("nombre");
    nav.push("otra");
    g.frames(3);
    g.sin_teclado(None);
    g.tocar("buscar");
    assert!(g.pide_teclado());
    g.teclado(false);
    assert!(nav.pop());
    g.frames(3);
    g.sin_teclado(None);
}

#[test]
fn u11_replace() {
    let _l = lock();
    let nav = paginas();
    let mut g = Gen::nueva(cuenta("cuenta-1"), None, Some(nav.clone()), |_| {});
    g.cerrar_a_mano("nombre");
    nav.replace("otra");
    g.frames(3);
    g.sin_teclado(None);
    g.tree.set_focus(Some(id("buscar")));
    assert!(g.pide_teclado(), "el cierre era de otro editor");
}

#[test]
fn u12_cambio_de_cuenta() {
    let _l = lock();
    let mut a = Gen::ficha(None);
    a.tocar("nombre");
    a.registry.change_owner("cuenta-2");
    let bytes = a.bytes();
    drop(a);
    let mut b = Gen::nueva(cuenta("cuenta-2"), Some(&bytes), None, ficha);
    b.sin_teclado(None);
    b.tocar("nombre");
    assert!(b.pide_teclado());
}

#[test]
fn u13_campo_sensible() {
    let _l = lock();
    let mut a = Gen::ficha(None);
    a.cerrar_a_mano("codigo");
    a.frames(3);
    a.sin_teclado(Some("codigo"));
    a.tocar("codigo");
    assert!(a.pide_teclado());
    let bytes = a.bytes();
    drop(a);
    Gen::ficha(Some(&bytes)).sin_teclado(None);
}

#[test]
fn u14_editor_desmontado() {
    let _l = lock();
    let mut g = Gen::ficha(None);
    g.cerrar_a_mano("nombre");
    g.tree.remove(id("nombre"));
    g.frames(2);
    assert_eq!((g.tree.focused(), g.tree.ime_active()), (None, None));
    g.teclado(true);
    assert_eq!(g.tree.ime_active(), None, "nada que recuperar");
}

#[test]
fn u15_perder_la_ventana_no_es_cerrar() {
    let _l = lock();
    let mut g = Gen::ficha(None);
    g.tocar("nombre");
    g.tree.set_window_active_for_test(false);
    g.tree.set_window_active_for_test(true);
    // Primera lectura al volver: Android todavía no lo repuso.
    g.teclado(false);
    assert!(g.pide_teclado());
    let bytes_abierto = {
        g.teclado(true);
        g.bytes()
    };
    drop(g);
    assert!(Gen::ficha(Some(&bytes_abierto)).pide_teclado());
}

#[cfg(debug_assertions)]
mod hot {
    use super::*;

    fn montado() -> (Gen, String) {
        let g = Gen::nueva(cuenta("cuenta-1"), None, None, |ui| {
            let nombre = texto("nombre", "Gómez");
            let notas = texto("notas", "Llamar");
            let columna = ui::view!(ui => Column { key: "campos",
                TextField { key: "nombre", text: bind(nombre) }
                TextArea { key: "notas", text: bind(notas), height: 120 }
            });
            anotar("columna", columna);
            ubicar_hijos(ui.tree());
        });
        (g, ui::hot::last_registered_view_id().expect("vista"))
    }

    fn ubicar_hijos(tree: &WidgetTree) {
        let hijos = tree.children(id("columna")).to_vec();
        for (nombre, i) in [("nombre", hijos.len() - 2), ("notas", hijos.len() - 1)] {
            anotar(nombre, hijos[i]);
        }
    }

    /// Una etiqueta nueva delante y otro tamaño de letra: los editores se reconstruyen.
    fn recargar(g: &mut Gen, vista: &str, tipo: &str) {
        let ir = format!(
            r#"Column {{ key: "campos",
                Text {{ key: "titulo", text: "{tipo}" }}
                TextField {{ key: "nombre", text: bind(nombre), {tipo}: 22 }}
                TextArea {{ key: "notas", text: bind(notas), height: 140, {tipo}: 22 }}
            }}"#
        );
        let ir = ui_view::encode(&ui_view::parse_view(ir.parse().unwrap()).unwrap());
        ui::hot::apply(&mut g.tree, vista, &ir).unwrap();
        ubicar_hijos(&g.tree);
        g.frames(2);
    }

    #[test]
    fn h01_recargar_no_abre_el_teclado_cerrado() {
        let _l = lock();
        for campo in ["nombre", "notas"] {
            let (mut g, vista) = montado();
            g.cerrar_a_mano(campo);
            recargar(&mut g, &vista, "font_size");
            g.sin_teclado(Some(campo));
            g.tocar(campo);
            assert!(g.pide_teclado(), "{campo}");
        }
    }

    #[test]
    fn h02_recargar_con_el_teclado_abierto_lo_conserva() {
        let _l = lock();
        for campo in ["nombre", "notas"] {
            let (mut g, vista) = montado();
            g.tocar(campo);
            recargar(&mut g, &vista, "font_size");
            assert!(g.pide_teclado() && g.tree.is_focused(id(campo)), "{campo}");
        }
    }
}
