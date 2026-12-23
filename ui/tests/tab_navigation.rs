//! P074 desde una app: TAB y Shift+TAB recorren un alta de clientes sin que la
//! app escriba una línea para eso. `App`, `view!`, `EditorRef`, `Navigator`,
//! `Dialog` y restauración reales.
//!
//! La traducción de la tecla de Android se prueba en el motor
//! (`engine/src/tab_android_tests.rs`); acá entra ya traducida. Datos sintéticos.

#![allow(missing_docs)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Size;
use engine::tree::{FocusPolicy, WidgetId, WidgetTree};
use ui::app::App;
use ui::controls::dialog::{Dialog, DialogProps};
use ui::nav::Navigator;
use ui::restore::{Config, RestorationRegistry, Snapshot};
use ui::{EditorRef, UiContext};

const VIEWPORT: [f32; 2] = [400.0, 600.0];
const TECLADO: f32 = 280.0;

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------- app

struct Alta {
    nombre: Signal<String>,
    cuit: Signal<String>,
    direccion: Signal<String>,
    clave: Signal<String>,
    notas: Signal<String>,
    error: Signal<bool>,
    con_direccion: Signal<bool>,
    ref_nombre: EditorRef,
    ref_cuit: EditorRef,
    ref_direccion: EditorRef,
    ref_clave: EditorRef,
    ref_notas: EditorRef,
    guardados: Cell<u32>,
}

impl Alta {
    fn nueva() -> Rc<Self> {
        let texto = |t: &str| Signal::new(t.to_owned());
        Rc::new(Self {
            nombre: texto("Ana"),
            cuit: texto("20-123"),
            direccion: texto("San Martín 1450"),
            clave: texto("clave-QA"),
            notas: texto("uno\ndos"),
            error: Signal::new(false),
            con_direccion: Signal::new(true),
            ref_nombre: EditorRef::new(),
            ref_cuit: EditorRef::new(),
            ref_direccion: EditorRef::new(),
            ref_clave: EditorRef::new(),
            ref_notas: EditorRef::new(),
            guardados: Cell::new(0),
        })
    }

    fn guardar(&self) {
        self.guardados.set(self.guardados.get() + 1);
        if self.cuit.get().len() != 11 {
            self.error.set(true);
            self.ref_cuit.focus();
        }
    }

    /// Acción «Siguiente» del teclado virtual en Nombre.
    fn siguiente(&self) {
        self.ref_cuit.focus();
    }

    fn textos(&self) -> [String; 5] {
        [
            &self.nombre,
            &self.cuit,
            &self.direccion,
            &self.clave,
            &self.notas,
        ]
        .map(Signal::get)
    }

    #[track_caller]
    fn intacta(&self) {
        assert_eq!(
            self.textos(),
            ["Ana", "20-123", "San Martín 1450", "clave-QA", "uno\ndos"]
        );
        assert_eq!(self.guardados.get(), 0, "TAB no guarda");
    }
}

thread_local! {
    static PAGINAS: RefCell<Vec<(Rc<Alta>, WidgetId)>> = const { RefCell::new(Vec::new()) };
}

fn pagina() -> (Rc<Alta>, WidgetId) {
    PAGINAS.with(|p| p.borrow().last().cloned().expect("sin página"))
}

fn alta(ui: &mut UiContext<'_>) {
    let a = Alta::nueva();
    let (boton, teclado) = (Rc::clone(&a), Rc::clone(&a));
    let scroll = ui::view!(ui => Scroll {
        key: "alta", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
            TextField { key: "nombre", text: bind(a.nombre), editor_ref: ref(a.ref_nombre), ime_action: "next", on_submit: action(teclado.siguiente) }
            if a.error { Row { key: "err", height: 60, Text { key: "te", text: "El CUIT no es válido" } } }
            TextField { key: "cuit", text: bind(a.cuit), editor_ref: ref(a.ref_cuit) }
            Row { key: "r1", height: 700, Text { key: "t1", text: "·" } }
            if a.con_direccion {
                TextField { key: "direccion", text: bind(a.direccion), editor_ref: ref(a.ref_direccion) }
            }
            Scroll { key: "acceso", direction: "vertical", width: "100%", height: 200, shrink: 0,
                Column { key: "ac", width: "100%",
                    Row { key: "r2", height: 400, Text { key: "t2", text: "·" } }
                    TextField { key: "clave", text: bind(a.clave), editor_ref: ref(a.ref_clave), secure: true, sensitive: true }
                    Row { key: "r3", height: 400, Text { key: "t3", text: "·" } }
                }
            }
            Row { key: "r4", height: 700, Text { key: "t4", text: "·" } }
            TextArea { key: "notas", text: bind(a.notas), height: 110, editor_ref: ref(a.ref_notas) }
            Button { key: "guardar", text: "Guardar", on_click: action(boton.guardar) }
        }
    });
    PAGINAS.with(|p| p.borrow_mut().push((a, scroll)));
}

// --------------------------------------------------------------- generación

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    teclado: f32,
}

const SIN: KeyModifiers = KeyModifiers {
    ctrl: false,
    shift: false,
    alt: false,
    cmd: false,
};

impl Gen {
    /// Un frame como `render_frame`.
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

    fn tecla(&mut self, key: EngineKey, modifiers: KeyModifiers) {
        self.tree.note_user_interaction();
        let text = (key == EngineKey::Tab).then_some('\t');
        let info = KeyInfo {
            key,
            text,
            modifiers,
        };
        let _ = route_key(&mut self.tree, &info);
        self.frames(2);
    }

    fn tab(&mut self) {
        self.tecla(EngineKey::Tab, SIN);
    }

    fn shift_tab(&mut self) {
        self.tecla(EngineKey::Tab, KeyModifiers { shift: true, ..SIN });
    }

    fn teclado(&mut self, visible: bool) {
        self.teclado = if visible { TECLADO } else { 0.0 };
        self.tree.set_ime_keyboard_inset_for_test(self.teclado);
        self.tree.set_keyboard_visible_for_test(visible);
        self.frames(3);
    }

    /// Nombre del control con foco.
    fn foco(&self) -> &'static str {
        let (a, _) = pagina();
        let editores = [
            ("nombre", &a.ref_nombre),
            ("cuit", &a.ref_cuit),
            ("direccion", &a.ref_direccion),
            ("clave", &a.ref_clave),
            ("notas", &a.ref_notas),
        ];
        let editor = editores.iter().find(|(_, r)| r.is_focused());
        match (editor, self.tree.focused()) {
            (Some((nombre, _)), _) => nombre,
            (None, Some(_)) => "otro",
            (None, None) => "ninguno",
        }
    }

    /// El control con foco se ve entero: recorta cada scroll y el teclado.
    #[track_caller]
    fn a_la_vista(&self) {
        let id = self.tree.focused().expect("sin foco");
        let mut cadena = vec![id];
        while let Some(padre) = self.tree.parent(*cadena.last().unwrap()) {
            cadena.push(padre);
        }
        let (mut origen, mut ve) = (0.0, [0.0, VIEWPORT[1] - self.teclado]);
        for nodo in cadena.into_iter().rev() {
            let layout = self.tree.layout(nodo).expect("sin layout");
            origen += layout.location.y;
            let caja = [origen, origen + layout.size.height];
            if nodo == id {
                let visto = caja[1].min(ve[1]) - caja[0].max(ve[0]);
                // Un área se muestra por su cursor: alcanza con su primera línea.
                let exigido = (caja[1] - caja[0] - 0.5).min(40.0);
                assert!(visto >= exigido, "{}: {caja:?} en {ve:?}", self.foco());
            }
            if self.tree.scrollable(nodo) {
                ve = [ve[0].max(caja[0]), ve[1].min(caja[1])];
                origen -= self.tree.scroll_offset(nodo)[1];
            }
        }
    }
}

impl Drop for Gen {
    fn drop(&mut self) {
        self.tree.teardown();
    }
}

fn montar(
    carga: Option<&[u8]>,
    memoria: Option<Snapshot>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let registry = RestorationRegistry::new(Config::new("qa013i6").owner("cuenta-1"));
    if let Some(bytes) = carga {
        registry.load_bytes(bytes).unwrap();
    }
    if let Some(snapshot) = memoria {
        registry.load(snapshot).unwrap();
    }
    PAGINAS.with(|p| p.borrow_mut().clear());
    let app = App::new("QA").restoration(registry.clone());
    let app = match nav {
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
        teclado: 0.0,
    };
    g.frames(3);
    g
}

fn abrir() -> (Gen, Rc<Alta>) {
    let g = montar(None, None, None, alta);
    (g, pagina().0)
}

const ORDEN: [&str; 6] = ["nombre", "cuit", "direccion", "clave", "notas", "otro"];

// ---------------------------------------------------------------- recorrido

#[test]
fn e01_ida_completa_con_y_sin_teclado() {
    let _l = lock();
    for teclado in [false, true] {
        let (mut g, a) = abrir();
        g.tab();
        g.teclado(teclado);
        for esperado in ORDEN.into_iter().skip(1).chain(ORDEN) {
            g.tab();
            assert_eq!(g.foco(), esperado);
            g.a_la_vista();
        }
        a.intacta();
    }
}

#[test]
fn e02_vuelta_completa_con_y_sin_teclado() {
    let _l = lock();
    for teclado in [false, true] {
        let (mut g, a) = abrir();
        g.shift_tab();
        assert_eq!(g.foco(), "otro", "sin foco, Shift+TAB va al último");
        g.teclado(teclado);
        for esperado in ORDEN
            .into_iter()
            .rev()
            .skip(1)
            .chain(ORDEN.into_iter().rev())
        {
            g.shift_tab();
            assert_eq!(g.foco(), esperado);
            g.a_la_vista();
        }
        a.intacta();
    }
}

#[test]
fn e03_cuit_invalido_foco_pedido_y_se_sigue_con_tab() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_nombre.focus();
    g.frames(2);
    g.teclado(true);
    a.guardar();
    g.frames(3);
    assert_eq!(g.foco(), "cuit");
    g.a_la_vista();
    g.tab();
    assert_eq!(g.foco(), "direccion");
    g.a_la_vista();
    g.shift_tab();
    assert_eq!(g.foco(), "cuit");
    g.a_la_vista();
    assert_eq!(a.guardados.get(), 1);
    assert_eq!(a.cuit.get(), "20-123");
}

#[test]
fn e04_el_boton_recibe_el_foco_y_solo_enter_lo_activa() {
    let _l = lock();
    let (mut g, a) = abrir();
    g.shift_tab();
    assert_eq!((g.foco(), a.guardados.get()), ("otro", 0));
    g.tecla(EngineKey::Enter, SIN);
    assert_eq!(a.guardados.get(), 1);
}

#[test]
fn e05_la_accion_siguiente_y_tab_llegan_al_mismo_campo() {
    let _l = lock();
    let mut destinos = Vec::new();
    for tecla in [EngineKey::Enter, EngineKey::Tab] {
        let (mut g, a) = abrir();
        a.ref_nombre.focus();
        g.frames(2);
        g.tecla(tecla, SIN);
        destinos.push(g.foco());
        a.intacta();
    }
    assert_eq!(destinos, ["cuit", "cuit"]);
}

#[test]
fn e06_salta_el_campo_desmontado_y_vuelve_cuando_se_monta() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_cuit.focus();
    g.frames(2);
    a.con_direccion.set(false);
    g.frames(2);
    g.tab();
    assert_eq!(g.foco(), "clave");
    a.con_direccion.set(true);
    g.frames(2);
    g.shift_tab();
    assert_eq!(g.foco(), "direccion");
    a.intacta();
}

#[test]
fn e07_tab_con_el_campo_enfocado_desmontado_sigue_funcionando() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_direccion.focus();
    g.frames(2);
    a.con_direccion.set(false);
    g.frames(2);
    assert_eq!(g.foco(), "ninguno");
    g.tab();
    assert_eq!(g.foco(), "nombre");
}

#[test]
fn e08_un_error_que_aparece_al_salir_del_campo() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_nombre.focus();
    g.frames(2);
    g.teclado(true);
    let id = g.tree.focused().unwrap();
    let error = a.error.clone();
    g.tree.add_blur_listener(
        id,
        Box::new(move |_, _| {
            error.set(true);
        }),
    );
    g.tab();
    assert_eq!(g.foco(), "cuit");
    g.a_la_vista();
    a.intacta();
}

// ------------------------------------------------------------- restauración

#[test]
fn f01_tras_recrear_sigue_desde_el_editor_restaurado() {
    let _l = lock();
    for bytes in [false, true] {
        let (mut g, a) = abrir();
        a.ref_direccion.focus();
        g.frames(2);
        let guardado = g.registry.save_bytes().unwrap();
        let memoria = g.registry.capture().unwrap();
        drop(g);
        let mut g = if bytes {
            montar(Some(&guardado), None, None, alta)
        } else {
            montar(None, Some(memoria), None, alta)
        };
        assert_eq!(g.foco(), "direccion", "restaurado");
        g.tab();
        assert_eq!(g.foco(), "clave");
        g.a_la_vista();
        g.shift_tab();
        g.shift_tab();
        assert_eq!(g.foco(), "cuit");
        pagina().0.intacta();
    }
}

#[test]
fn f02_la_clave_no_queda_en_lo_guardado_al_pasar_con_tab() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_direccion.focus();
    g.frames(2);
    g.tab();
    assert_eq!(g.foco(), "clave");
    let bytes = g.registry.save_bytes().unwrap();
    assert!(!bytes.windows(8).any(|v| v == b"clave-QA"));
    a.intacta();
}

// ------------------------------------------------------------ navegación

fn dos_paginas() -> Navigator {
    let nav = Navigator::new();
    nav.route("alta", |ui, _: String| alta(ui));
    nav.route("otra", |ui, _: String| alta(ui));
    nav.start("alta");
    nav.without_transition();
    nav
}

#[test]
fn g01_un_blur_que_abre_otra_pagina() {
    let _l = lock();
    let nav = dos_paginas();
    let mut g = montar(None, None, Some(nav.clone()), |_| {});
    let (vieja, _) = pagina();
    vieja.ref_nombre.focus();
    g.frames(2);
    let id = g.tree.focused().unwrap();
    let abre = nav.clone();
    g.tree
        .add_blur_listener(id, Box::new(move |_, _| abre.push("otra")));
    g.tab();
    g.frames(3);
    assert_eq!(nav.stack().get().len(), 2);
    g.tab();
    assert!(
        [&vieja.ref_nombre, &vieja.ref_cuit]
            .iter()
            .all(|r| !r.is_focused()),
        "la página tapada no recibe TAB"
    );
    assert_eq!(g.foco(), "nombre", "primer campo de la nueva");
    pagina().0.intacta();
    vieja.intacta();
}

#[test]
fn g02_volver_atras_y_seguir_con_tab() {
    let _l = lock();
    let nav = dos_paginas();
    let mut g = montar(None, None, Some(nav.clone()), |_| {});
    let (vieja, _) = pagina();
    vieja.ref_cuit.focus();
    g.frames(2);
    nav.push("otra");
    g.frames(4);
    g.tab();
    g.tab();
    assert!(nav.pop());
    g.frames(4);
    vieja.ref_cuit.focus();
    g.frames(2);
    g.tab();
    assert!(vieja.ref_direccion.is_focused());
    vieja.intacta();
}

#[test]
fn g03_reemplazar_la_pagina_en_medio_del_foco() {
    let _l = lock();
    let nav = dos_paginas();
    let mut g = montar(None, None, Some(nav.clone()), |_| {});
    let (vieja, _) = pagina();
    vieja.ref_cuit.focus();
    g.frames(2);
    let id = g.tree.focused().unwrap();
    let cambia = nav.clone();
    g.tree
        .add_focus_listener(id, Box::new(move |_, _| cambia.replace("otra")));
    g.tab();
    g.shift_tab();
    g.frames(4);
    assert_eq!(nav.stack().get(), ["otra"]);
    g.tab();
    assert_eq!(g.foco(), "nombre");
    pagina().0.intacta();
}

// ------------------------------------------------------------------ diálogo

/// Dos campos dentro de un `Dialog` real, sobre el alta.
fn con_dialogo(g: &mut Gen) -> (Dialog, EditorRef, EditorRef, ui::Scope) {
    let (uno, dos) = (EditorRef::new(), EditorRef::new());
    let (a, b) = (uno.clone(), dos.clone());
    let scope = ui::Scope::new();
    scope.bind(&g.tree).expect("mismo árbol");
    let props = DialogProps {
        title: "Confirmar".into(),
        dismiss_on_escape: true,
        close_on_backdrop: false,
        initial_focus: None,
    };
    let mut dialogo = Dialog::new(&scope, &mut g.tree, props, move |tree, scope, panel| {
        let (t1, t2) = (Signal::new("uno".to_owned()), Signal::new("dos".to_owned()));
        let mut ui = UiContext::new(tree, scope, panel).expect("contexto");
        let ui = &mut ui;
        let (a, b) = (a.clone(), b.clone());
        ui::view!(ui => Column { key: "d", width: 280,
            TextField { key: "a", text: bind(t1), editor_ref: ref(a) }
            TextField { key: "b", text: bind(t2), editor_ref: ref(b) }
        })
    });
    dialogo.open(&mut g.tree);
    g.frames(3);
    (dialogo, uno, dos, scope)
}

#[test]
fn h01_tab_no_sale_del_dialogo_y_al_cerrar_vuelve() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_cuit.focus();
    g.frames(2);
    let (mut dialogo, uno, dos, _scope) = con_dialogo(&mut g);
    g.tab();
    assert!(uno.is_focused());
    let mut visitas = 0;
    for _ in 0..6 {
        g.tab();
        visitas += u32::from(dos.is_focused());
        assert!(!["nombre", "cuit", "direccion", "clave", "notas"].contains(&g.foco()));
    }
    assert!(visitas >= 2, "da la vuelta dentro");
    for _ in 0..4 {
        g.shift_tab();
        assert!(!["nombre", "cuit", "direccion", "clave", "notas"].contains(&g.foco()));
    }
    dialogo.close(&mut g.tree);
    g.frames(3);
    assert_eq!(g.foco(), "cuit", "devuelve el foco");
    g.tab();
    assert_eq!(g.foco(), "direccion");
    a.intacta();
}

#[test]
fn h02_el_dialogo_no_reabre_el_teclado_cerrado_a_mano() {
    let _l = lock();
    let (mut g, _a) = abrir();
    let (_dialogo, uno, dos, _scope) = con_dialogo(&mut g);
    uno.focus();
    g.frames(2);
    g.teclado(true);
    assert!(g.tree.ime_active().is_some());
    g.teclado(false);
    assert_eq!(g.tree.ime_active(), None, "lo cerró el usuario");
    g.tab();
    assert!(dos.is_focused());
    assert_eq!(g.tree.ime_active(), None);
}

#[test]
fn h03_cerrado_a_mano_el_formulario_se_recorre_sin_teclado() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_nombre.focus();
    g.frames(2);
    g.teclado(true);
    g.teclado(false);
    for esperado in ORDEN.into_iter().skip(1).chain(ORDEN) {
        g.tab();
        assert_eq!((g.foco(), g.tree.ime_active()), (esperado, None));
        g.a_la_vista();
    }
    a.ref_cuit.focus();
    g.frames(2);
    assert_eq!(
        g.tree.ime_active(),
        g.tree.focused(),
        "la app sí puede pedirlo"
    );
    a.intacta();
}

#[test]
fn h04_un_control_fuera_de_tab_no_se_alcanza() {
    let _l = lock();
    let (mut g, a) = abrir();
    a.ref_cuit.focus();
    g.frames(2);
    let id = g.tree.focused().unwrap();
    g.tree.set_focus(None);
    g.tree.set_focus_policy(id, FocusPolicy::NONE);
    g.tab();
    g.tab();
    assert_eq!(g.foco(), "direccion");
}
