//! P078 y P079 desde una app: enfocar un campo inválido lo deja a la vista
//! aunque el mensaje de error cambie el layout en el mismo frame o el campo esté
//! dentro de otro scroll. `App`, `view!`, `EditorRef`, `Navigator` y
//! restauración reales; se mide la posición en la ventana, no el booleano.
//!
//! El teclado virtual se simula con el inset que publicaría Android. Los datos
//! son sintéticos y no hay red: la respuesta del servidor se entrega a mano.

#![allow(missing_docs)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Size;
use engine::tree::{WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Hold, RestorationRegistry, Snapshot};
use ui::{EditorRef, UiContext};

const VIEWPORT: [f32; 2] = [400.0, 600.0];
const TECLADO: f32 = 300.0;

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------------ modelo

/// Alta de cliente: datos fiscales arriba, contacto en un scroll propio y notas
/// al final.
struct Registro {
    razon: Signal<String>,
    cuit: Signal<String>,
    telefono: Signal<String>,
    correo: Signal<String>,
    notas: Signal<String>,
    error_cuit: Signal<bool>,
    error_correo: Signal<bool>,
    error_notas: Signal<bool>,
    ref_razon: EditorRef,
    ref_cuit: EditorRef,
    ref_correo: EditorRef,
    ref_notas: EditorRef,
}

impl Registro {
    fn nuevo() -> Rc<Self> {
        let texto = |inicial: &str| Signal::new(inicial.to_owned());
        Rc::new(Self {
            razon: texto("Corralón El Molino"),
            cuit: texto("30-00000000-0"),
            telefono: texto("555-0100"),
            correo: texto("compras@@ejemplo"),
            notas: texto("Portón verde."),
            error_cuit: Signal::new(false),
            error_correo: Signal::new(false),
            error_notas: Signal::new(false),
            ref_razon: EditorRef::new(),
            ref_cuit: EditorRef::new(),
            ref_correo: EditorRef::new(),
            ref_notas: EditorRef::new(),
        })
    }

    /// Lo que hace «Guardar»: marca el error y pide el foco, todo en el mismo
    /// callback.
    fn guardar(&self) {
        if !self.correo.get().contains("@ejemplo.") {
            self.error_correo.set(true);
            self.ref_correo.focus();
        }
    }

    /// Respuesta del servidor: el CUIT ya existe.
    fn cuit_repetido(&self) {
        self.error_cuit.set(true);
        self.ref_cuit.focus();
    }
}

thread_local! {
    static PAGINAS: RefCell<Vec<(Rc<Registro>, WidgetId)>> = const { RefCell::new(Vec::new()) };
    static ESPERA: RefCell<Option<Hold>> = const { RefCell::new(None) };
}

/// Última página montada: su modelo y su scroll.
fn pagina() -> (Rc<Registro>, WidgetId) {
    PAGINAS.with(|p| p.borrow().last().cloned().expect("sin página"))
}

fn formulario(ui: &mut UiContext<'_>) {
    let r = Registro::nuevo();
    let scroll = ui::view!(ui => Scroll {
        key: "pagina", direction: "vertical", width: 400, height: 600,
        Column { key: "campos", width: "100%",
            Row { key: "titulo", height: 120, Text { key: "tt", text: "Alta de cliente" } }
            TextField { key: "razon", text: bind(r.razon), editor_ref: ref(r.ref_razon) }
            if r.error_cuit {
                Row { key: "ec", height: 48, Text { key: "tec", text: "Ese CUIT ya existe" } }
            }
            TextField { key: "cuit", text: bind(r.cuit), editor_ref: ref(r.ref_cuit) }
            Row { key: "fiscal", height: 700, Text { key: "tf", text: "·" } }
            Scroll { key: "contacto", direction: "vertical", width: 380, height: 240,
                Column { key: "cc", width: "100%",
                    Row { key: "c1", height: 300, Text { key: "tc1", text: "·" } }
                    TextField { key: "telefono", text: bind(r.telefono) }
                    if r.error_correo {
                        Row { key: "eco", height: 48, Text { key: "teco", text: "Correo inválido" } }
                    }
                    TextField { key: "correo", text: bind(r.correo), editor_ref: ref(r.ref_correo) }
                    Row { key: "c2", height: 300, Text { key: "tc2", text: "·" } }
                }
            }
            Row { key: "envio", height: 700, Text { key: "te", text: "·" } }
            if r.error_notas {
                Row { key: "en", height: 48, Text { key: "ten", text: "Falta el horario" } }
            }
            TextArea { key: "notas", text: bind(r.notas), height: 120, editor_ref: ref(r.ref_notas) }
            Row { key: "pie", height: 700, Text { key: "tp", text: "·" } }
        }
    });
    PAGINAS.with(|p| p.borrow_mut().push((r, scroll)));
}

// --------------------------------------------------------------- generación

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    teclado: f32,
}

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

    fn y(&self, scroll: WidgetId) -> f32 {
        self.tree.scroll_offset(scroll)[1]
    }

    fn mover(&mut self, scroll: WidgetId, y: f32) {
        let _ = self.tree.set_scroll_offset(scroll, [0.0, y]);
        self.frames(2);
        assert_eq!(self.y(scroll), y, "precondición");
    }

    fn abrir_teclado(&mut self, alto: f32) {
        self.teclado = alto;
        self.tree.set_ime_keyboard_inset_for_test(alto);
        self.frames(3);
    }

    /// El scroll del bloque de contacto de `pagina`.
    fn contacto(&self, pagina: WidgetId) -> WidgetId {
        let columna = self.tree.children(pagina)[0];
        *self
            .tree
            .children(columna)
            .iter()
            .find(|id| {
                self.tree
                    .layout(**id)
                    .is_some_and(|l| l.size.height == 240.0)
            })
            .expect("sin bloque de contacto")
    }

    /// Tramo vertical de `id` en la ventana y el trozo que de verdad se ve,
    /// recortado por cada scroll que lo contiene y por el teclado.
    fn tramo(&self, id: WidgetId) -> ([f32; 2], [f32; 2]) {
        let mut cadena = vec![id];
        while let Some(padre) = self.tree.parent(*cadena.last().unwrap()) {
            cadena.push(padre);
        }
        let mut origen = 0.0;
        let mut ve = [0.0, VIEWPORT[1] - self.teclado];
        for nodo in cadena.into_iter().rev() {
            let layout = self.tree.layout(nodo).expect("sin layout");
            origen += layout.location.y;
            let caja = [origen, origen + layout.size.height];
            if nodo == id {
                return (caja, [caja[0].max(ve[0]), caja[1].min(ve[1])]);
            }
            if self.tree.scrollable(nodo) {
                ve = [ve[0].max(caja[0]), ve[1].min(caja[1])];
                origen -= self.tree.scroll_offset(nodo)[1];
            }
        }
        unreachable!("la cadena termina en `id`")
    }

    /// El editor con foco se ve entero.
    #[track_caller]
    fn enfocado_a_la_vista(&self, que: &str) -> WidgetId {
        let id = self
            .tree
            .focused()
            .unwrap_or_else(|| panic!("{que}: sin foco"));
        let (caja, visto) = self.tramo(id);
        assert!(
            visto[1] - visto[0] >= caja[1] - caja[0] - 0.5,
            "{que}: ocupa {caja:?} y se ve {visto:?}"
        );
        id
    }

    /// Varios frames más sin que se mueva nada.
    #[track_caller]
    fn quieto(&mut self, scrolls: &[WidgetId]) {
        let antes: Vec<f32> = scrolls.iter().map(|id| self.y(*id)).collect();
        for _ in 0..5 {
            self.frame();
            let ahora: Vec<f32> = scrolls.iter().map(|id| self.y(*id)).collect();
            assert_eq!(ahora, antes, "se siguió moviendo");
        }
    }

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
        self.frame();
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

fn montar(
    carga: Option<Carga>,
    nav: Option<Navigator>,
    root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
) -> Gen {
    let registry = RestorationRegistry::new(Config::new("qa013i5").owner("cuenta-1"));
    match carga {
        Some(Carga::Memoria(snapshot)) => registry.load(snapshot).unwrap(),
        Some(Carga::Bytes(bytes)) => registry.load_bytes(&bytes).unwrap(),
        None => {}
    }
    PAGINAS.with(|p| p.borrow_mut().clear());
    ESPERA.with(|e| drop(e.borrow_mut().take()));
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
        teclado: 0.0,
    }
}

fn abrir() -> (Gen, Rc<Registro>, WidgetId) {
    let mut g = montar(None, None, formulario);
    g.frames(3);
    let (r, scroll) = pagina();
    (g, r, scroll)
}

/// Recreación con el mismo proceso y muerte del proceso (solo bytes).
fn guardar(g: Gen, bytes: bool) -> Carga {
    let carga = if bytes {
        Carga::Bytes(g.registry.save_bytes().unwrap())
    } else {
        Carga::Memoria(g.registry.capture().unwrap())
    };
    drop(g);
    carga
}

// ================================================= C: formulario comercial (12)

#[test]
fn c01_correo_invalido_mensaje_y_foco_en_el_mismo_frame() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.guardar();
    g.frames(2);
    let campo = g.enfocado_a_la_vista("correo");
    let contacto = g.contacto(scroll);
    assert!(
        g.y(scroll) > 0.0 && g.y(contacto) > 0.0,
        "se movieron los dos"
    );
    g.quieto(&[scroll, contacto]);
    g.escribir("x");
    assert_eq!(g.enfocado_a_la_vista("tras escribir"), campo);
    assert!(r.correo.get().contains('x'));
}

#[test]
fn c02_desde_cualquier_posicion_de_los_dos_scrolls() {
    let _l = lock();
    for (fuera, dentro) in [(0.0, 0.0), (300.0, 200.0), (1500.0, 0.0), (2000.0, 440.0)] {
        let (mut g, r, scroll) = abrir();
        let contacto = g.contacto(scroll);
        g.mover(scroll, fuera);
        g.mover(contacto, dentro);
        r.guardar();
        g.frames(2);
        g.enfocado_a_la_vista(&format!("desde {fuera}/{dentro}"));
        g.quieto(&[scroll, contacto]);
    }
}

#[test]
fn c03_error_del_servidor_mientras_el_usuario_mira_otra_parte() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.ref_notas.focus();
    g.frames(3);
    assert!(g.y(scroll) > 1000.0, "está en las notas");
    r.cuit_repetido();
    g.frames(2);
    g.enfocado_a_la_vista("cuit");
    assert!(g.y(scroll) < 300.0, "volvió arriba");
    g.quieto(&[scroll]);
}

#[test]
fn c04_area_de_notas_con_mensaje_encima() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.error_notas.set(true);
    r.ref_notas.focus();
    g.frames(2);
    let area = g.tree.focused().expect("notas con foco");
    let (caja, visto) = g.tramo(area);
    // Un área se muestra por su cursor, no entera: su única línea está arriba.
    assert!(
        visto[1] - visto[0] > 20.0,
        "ocupa {caja:?} y se ve {visto:?}"
    );
    g.quieto(&[scroll]);
}

#[test]
fn c05_con_el_teclado_ya_abierto() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.ref_razon.focus();
    g.frames(2);
    g.abrir_teclado(TECLADO);
    r.guardar();
    g.frames(3);
    g.enfocado_a_la_vista("correo sobre el teclado");
    let contacto = g.contacto(scroll);
    g.quieto(&[scroll, contacto]);
}

#[test]
fn c06_el_teclado_se_abre_por_ese_foco() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.guardar();
    g.frame();
    g.abrir_teclado(TECLADO);
    g.enfocado_a_la_vista("correo con teclado nuevo");
    let contacto = g.contacto(scroll);
    g.quieto(&[scroll, contacto]);
}

#[test]
fn c07_guardar_otra_vez_vuelve_a_mostrar_el_mismo_error() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.guardar();
    g.frames(2);
    let campo = g.enfocado_a_la_vista("primera vez");
    // El usuario se va a mirar otra cosa sin tocar ningún campo.
    g.mover(scroll, 0.0);
    r.guardar();
    g.frames(2);
    assert_eq!(g.enfocado_a_la_vista("segunda vez"), campo);
}

#[test]
fn c08_dos_errores_seguidos_queda_el_ultimo() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.guardar();
    r.cuit_repetido();
    g.frames(3);
    g.enfocado_a_la_vista("último pedido");
    assert!(r.ref_cuit.is_focused() && !r.ref_correo.is_focused());
    // El CUIT ya se veía: el pedido viejo no llegó a mover nada.
    let contacto = g.contacto(scroll);
    assert_eq!([g.y(scroll), g.y(contacto)], [0.0, 0.0]);
    g.quieto(&[scroll]);
}

#[test]
fn c11_gana_el_ultimo_pedido_en_cualquier_orden() {
    let _l = lock();
    for vuelta in 0..12 {
        let (mut g, r, _) = abrir();
        let refs = [&r.ref_razon, &r.ref_cuit, &r.ref_correo, &r.ref_notas];
        for paso in 0..4 {
            refs[(vuelta + paso * (1 + vuelta % 2 * 2)) % 4].focus();
        }
        let ultimo = refs[(vuelta + 3 * (1 + vuelta % 2 * 2)) % 4];
        g.frames(2);
        for (i, r) in refs.iter().enumerate() {
            assert_eq!(
                r.is_focused(),
                std::ptr::eq(*r, ultimo),
                "vuelta {vuelta}, {i}"
            );
        }
    }
}

#[test]
fn c12_un_pedido_viejo_no_roba_el_foco_al_montarse_tarde() {
    let _l = lock();
    let mostrar = Signal::new(false);
    let (fila, texto) = (EditorRef::new(), Signal::new(String::new()));
    let (visible, viejo) = (mostrar.clone(), fila.clone());
    let mut g = montar(None, None, move |ui| {
        let _ = ui::view!(ui => Column { key: "extra",
            if visible {
                TextField { key: "fila", text: bind(texto), editor_ref: ref(viejo) }
            }
        });
        formulario(ui);
    });
    g.frames(3);
    let (r, _) = pagina();
    fila.focus();
    r.ref_razon.focus();
    g.frames(2);
    assert!(r.ref_razon.is_focused());
    mostrar.set(true);
    g.frames(2);
    assert!(
        r.ref_razon.is_focused(),
        "el pedido de la fila era anterior"
    );
    // Uno nuevo sí vale, y también antes de montarse.
    mostrar.set(false);
    g.frames(2);
    fila.focus();
    g.frames(2);
    mostrar.set(true);
    g.frames(2);
    assert!(fila.is_focused());
}

#[test]
fn c09_corregir_quita_el_mensaje_sin_perder_el_campo() {
    let _l = lock();
    let (mut g, r, _) = abrir();
    r.guardar();
    g.frames(2);
    let campo = g.enfocado_a_la_vista("con error");
    r.error_correo.set(false);
    g.frames(2);
    assert_eq!(g.enfocado_a_la_vista("sin error"), campo);
}

#[test]
fn c10_validar_mientras_se_escribe_no_tapa_el_campo() {
    let _l = lock();
    let (mut g, r, scroll) = abrir();
    r.correo.set("compras".to_owned());
    r.ref_correo.focus();
    g.frames(3);
    g.enfocado_a_la_vista("antes de escribir");
    // Al filo de la vista, para que el mensaje lo empuje fuera.
    let campo = g.tree.focused().unwrap();
    let contacto = g.contacto(scroll);
    let error = r.error_correo.clone();
    let _ = g.tree.add_change_listener(
        campo,
        Box::new(move |_, _, _| {
            error.set(true);
        }),
    );
    g.escribir("@");
    g.frame();
    // Al escribir se sigue el cursor (20 px en el centro de los 40 del campo).
    let (caja, visto) = g.tramo(campo);
    assert!(
        visto[0] <= caja[0] + 10.0 && visto[1] >= caja[0] + 30.0,
        "cursor tapado: ocupa {caja:?} y se ve {visto:?}"
    );
    g.quieto(&[scroll, contacto]);
}

// ======================================================= R: restauración (6)

#[test]
fn r01_dos_scrolls_vuelven_sin_saltos_aunque_no_se_vea_el_foco() {
    let _l = lock();
    for bytes in [false, true] {
        let (mut a, r, scroll) = abrir();
        r.ref_correo.focus();
        a.frames(2);
        let contacto = a.contacto(scroll);
        a.mover(scroll, 300.0);
        a.mover(contacto, 60.0);
        let mut b = montar(Some(guardar(a, bytes)), None, formulario);
        for paso in 0..8 {
            b.frame();
            let (_, scroll) = pagina();
            let ahora = [b.y(scroll), b.y(b.contacto(scroll))];
            assert_eq!(ahora, [300.0, 60.0], "bytes {bytes}, frame {paso}");
        }
        assert!(b.tree.focused().is_some(), "el foco también vuelve");
    }
}

#[test]
fn r02_un_error_nuevo_tras_restaurar_se_muestra() {
    let _l = lock();
    for bytes in [false, true] {
        let (mut a, _, scroll) = abrir();
        a.mover(scroll, 1900.0);
        let mut b = montar(Some(guardar(a, bytes)), None, formulario);
        b.frames(3);
        let (r, scroll) = pagina();
        assert_eq!(b.y(scroll), 1900.0);
        r.guardar();
        b.frames(2);
        b.enfocado_a_la_vista("correo tras restaurar");
        let contacto = b.contacto(scroll);
        b.quieto(&[scroll, contacto]);
    }
}

#[test]
fn r03_pedir_el_foco_que_se_restauro_lo_muestra() {
    let _l = lock();
    for bytes in [false, true] {
        let (mut a, r, scroll) = abrir();
        r.ref_correo.focus();
        a.frames(2);
        a.mover(scroll, 0.0);
        let mut b = montar(Some(guardar(a, bytes)), None, formulario);
        b.frames(3);
        let (r, scroll) = pagina();
        assert_eq!(b.y(scroll), 0.0, "restaurar no mueve");
        r.guardar();
        b.frames(2);
        b.enfocado_a_la_vista("correo pedido por la app");
    }
}

#[test]
fn r04_foco_en_el_primer_frame_gana_a_la_posicion_guardada() {
    let _l = lock();
    for bytes in [false, true] {
        let (mut a, _, scroll) = abrir();
        a.mover(scroll, 1900.0);
        let mut b = montar(Some(guardar(a, bytes)), None, formulario);
        let (r, scroll) = pagina();
        r.cuit_repetido();
        b.frames(4);
        b.enfocado_a_la_vista("cuit desde el primer frame");
        b.quieto(&[scroll]);
    }
}

#[test]
fn r05_foco_mientras_la_restauracion_espera_datos() {
    let _l = lock();
    for bytes in [false, true] {
        let (mut a, _, scroll) = abrir();
        a.mover(scroll, 1900.0);
        let mut b = montar(Some(guardar(a, bytes)), None, |ui| {
            let espera = restore::hold(ui);
            ESPERA.with(|e| *e.borrow_mut() = Some(espera));
            formulario(ui);
        });
        b.frames(2);
        let (r, scroll) = pagina();
        r.guardar();
        b.frames(2);
        b.enfocado_a_la_vista("correo con la restauración en espera");
        ESPERA
            .with(|e| e.borrow_mut().take())
            .expect("espera")
            .release();
        b.frames(4);
        b.enfocado_a_la_vista("al llegar los datos");
        b.quieto(&[scroll]);
    }
}

#[test]
fn r06_recrear_con_el_error_a_la_vista_no_acumula() {
    let _l = lock();
    let (mut a, r, scroll) = abrir();
    r.ref_correo.focus();
    a.frames(3);
    a.enfocado_a_la_vista("original");
    let esperado = [a.y(scroll), a.y(a.contacto(scroll))];
    let mut carga = guardar(a, true);
    for vuelta in 0..5 {
        let mut b = montar(Some(carga), None, formulario);
        b.frames(4);
        let (_, scroll) = pagina();
        assert_eq!(
            [b.y(scroll), b.y(b.contacto(scroll))],
            esperado,
            "vuelta {vuelta}"
        );
        b.enfocado_a_la_vista("recreado");
        carga = guardar(b, true);
    }
}

// ========================================================= N: navegación (6)

/// `lista` es un formulario; `alta` otro que enfoca su correo al montarse.
fn navegacion() -> Navigator {
    let nav = Navigator::new();
    nav.route("lista", |ui, _| formulario(ui));
    nav.route("alta", |ui, _| {
        formulario(ui);
        pagina().0.guardar();
    });
    nav.route("vacia", |ui, _| {
        let _ = ui.text("sin editor").mount();
    });
    nav.start("lista");
    nav.without_transition();
    nav
}

fn abrir_nav() -> (Gen, Navigator, Rc<Registro>, WidgetId) {
    let nav = navegacion();
    let mut g = montar(None, Some(nav.clone()), |_| {});
    g.frames(3);
    let (r, scroll) = pagina();
    (g, nav, r, scroll)
}

#[test]
fn n01_la_pagina_nueva_enfoca_al_montarse() {
    let _l = lock();
    let (mut g, nav, _, _) = abrir_nav();
    nav.push("alta");
    g.frames(3);
    g.enfocado_a_la_vista("alta recién abierta");
    let (_, alta) = pagina();
    let contacto = g.contacto(alta);
    g.quieto(&[alta, contacto]);
}

#[test]
fn n02_abrir_y_volver_enseguida_no_mueve_la_de_abajo() {
    let _l = lock();
    let (mut g, nav, _, lista) = abrir_nav();
    g.mover(lista, 300.0);
    nav.push("alta");
    g.frame();
    assert!(nav.pop());
    g.frames(4);
    assert_eq!(g.y(lista), 300.0);
    assert_eq!(g.tree.focused(), None);
}

#[test]
fn n03_volver_recupera_la_posicion_sin_saltos() {
    let _l = lock();
    let (mut g, nav, r, lista) = abrir_nav();
    r.ref_correo.focus();
    g.frames(2);
    g.mover(lista, 100.0);
    nav.push("alta");
    g.frames(3);
    assert!(nav.pop());
    for paso in 0..6 {
        g.frame();
        assert_eq!(g.y(lista), 100.0, "frame {paso}");
    }
}

#[test]
fn n04_pedir_foco_en_una_pagina_tapada_no_mueve_la_visible() {
    let _l = lock();
    let (mut g, nav, r, lista) = abrir_nav();
    g.mover(lista, 200.0);
    nav.push("alta");
    g.frames(3);
    let (_, alta) = pagina();
    let antes = g.y(alta);
    r.cuit_repetido();
    g.frames(3);
    assert_eq!(g.y(alta), antes, "la visible no se mueve");
    assert!(nav.pop());
    g.frames(4);
    // El pedido no dejó nada roto: se puede volver a pedir.
    r.guardar();
    g.frames(3);
    g.enfocado_a_la_vista("correo de vuelta en la lista");
}

#[test]
fn n05_foco_pendiente_y_cambio_de_pagina_en_el_mismo_frame() {
    let _l = lock();
    let (mut g, nav, r, lista) = abrir_nav();
    r.guardar();
    nav.push("vacia");
    g.frames(4);
    assert_eq!(g.tree.focused(), None, "nadie se queda con el foco");
    assert!(nav.pop());
    g.frames(4);
    if g.tree.focused().is_some() {
        g.enfocado_a_la_vista("si el foco vuelve, se ve");
    } else {
        assert_eq!(g.y(lista), 0.0);
    }
}

#[test]
fn n06_ida_y_vuelta_repetida_siempre_muestra_el_campo() {
    let _l = lock();
    let (mut g, nav, r, _) = abrir_nav();
    for vuelta in 0..10 {
        nav.push("alta");
        g.frames(3);
        g.enfocado_a_la_vista(&format!("alta {vuelta}"));
        assert!(nav.pop());
        g.frames(2);
        r.cuit_repetido();
        g.frames(2);
        g.enfocado_a_la_vista(&format!("lista {vuelta}"));
    }
}
