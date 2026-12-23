//! P074: la tecla TAB de Android navega como en escritorio y no escribe.
//!
//! Android entrega TAB como `Key::Character("\t")`; escritorio, como
//! `NamedKey::Tab`. Cada prueba recorre la traducción real
//! ([`KeyboardState::translate`]), el ruteo ([`route_key`]) y los editores, y
//! mira lo observable: qué texto queda y qué control termina con el foco.

use std::cell::RefCell;
use std::rc::Rc;

use winit::event::ElementState;
use winit::keyboard::{Key, KeyCode, NamedKey, NativeKeyCode, PhysicalKey, SmolStr};

use crate::config::ImeEvent;
use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers, KeyboardState, RawKey, route_key};
use crate::taffy::prelude::{Display, FlexDirection, Size, Style, length};
use crate::text_area::{TextArea, TextAreaOpts};
use crate::text_field::{TextField, TextFieldOpts};
use crate::tree::{FocusOrigin, FocusPolicy, Paint, WidgetId, WidgetTree};

const VIEW: Size<f32> = Size {
    width: 400.0,
    height: 600.0,
};
const TECLADO: f32 = 250.0;

// -------------------------------------------------------------- pulsaciones

/// Una pulsación tal como la entrega winit, sin pasar por el sistema.
#[derive(Clone)]
struct Tecla {
    fisica: PhysicalKey,
    logica: Key,
    texto: Option<&'static str>,
    android: bool,
}

const fn code(code: KeyCode) -> PhysicalKey {
    PhysicalKey::Code(code)
}

/// `KEYCODE_TAB` en Android: el `KeyCharacterMap` le asigna `'\t'`, con y sin
/// Shift.
fn tab_android() -> Tecla {
    Tecla {
        fisica: code(KeyCode::Tab),
        logica: Key::Character(SmolStr::new("\t")),
        texto: Some("\t"),
        android: true,
    }
}

/// TAB en macOS, Windows y Linux.
fn tab_escritorio() -> Tecla {
    Tecla {
        fisica: code(KeyCode::Tab),
        logica: Key::Named(NamedKey::Tab),
        texto: Some("\t"),
        android: false,
    }
}

fn letra(fisica: KeyCode, c: &'static str) -> Tecla {
    Tecla {
        fisica: code(fisica),
        logica: Key::Character(SmolStr::new(c)),
        texto: Some(c),
        android: true,
    }
}

const SHIFT: KeyModifiers = KeyModifiers {
    ctrl: false,
    shift: true,
    alt: false,
    cmd: false,
};
const CTRL: KeyModifiers = KeyModifiers {
    ctrl: true,
    shift: false,
    alt: false,
    cmd: false,
};

fn traducir(
    t: &Tecla,
    mods: KeyModifiers,
    estado: ElementState,
    repetida: bool,
) -> Option<KeyInfo> {
    let mut kb = KeyboardState::new();
    kb.set_modifiers(mods);
    kb.translate(&RawKey {
        state: estado,
        repeat: repetida,
        physical_key: t.fisica,
        logical_key: &t.logica,
        // Android no manda texto al soltar.
        text: t.texto.filter(|_| estado == ElementState::Pressed),
        android: t.android,
    })
}

/// Pulsa y suelta. Devuelve si alguien consumió la pulsación.
fn pulsar(tree: &mut WidgetTree, t: &Tecla, mods: KeyModifiers) -> bool {
    let abajo = traducir(t, mods, ElementState::Pressed, false);
    let consumida = abajo.is_some_and(|info| route_key(tree, &info));
    if let Some(info) = traducir(t, mods, ElementState::Released, false) {
        route_key(tree, &info);
    }
    consumida
}

fn tab(tree: &mut WidgetTree) {
    pulsar(tree, &tab_android(), KeyModifiers::default());
}

fn shift_tab(tree: &mut WidgetTree) {
    pulsar(tree, &tab_android(), SHIFT);
}

// --------------------------------------------------------------- formulario

fn estilo(dir: FlexDirection, tam: [f32; 2]) -> Style {
    Style {
        flex_direction: dir,
        flex_shrink: 0.0,
        size: Size {
            width: length(tam[0]),
            height: length(tam[1]),
        },
        ..Style::default()
    }
}

fn caja(tree: &mut WidgetTree, padre: Option<WidgetId>, tam: [f32; 2]) -> WidgetId {
    tree.create_widget(padre, estilo(FlexDirection::Column, tam), Paint::None)
}

fn scroll(tree: &mut WidgetTree, padre: Option<WidgetId>, tam: [f32; 2]) -> WidgetId {
    let id = caja(tree, padre, tam);
    tree.set_scrollable(id, true);
    id
}

fn frame(tree: &mut WidgetTree) {
    for _ in 0..4 {
        if tree.needs_layout(VIEW) {
            let root = tree.root().expect("raíz");
            assert!(tree.compute_layout(root, VIEW));
            let _ = tree.run_post_layout_hooks();
        }
        tree.run_ime_avoidance_post_layout_for_test([VIEW.width, VIEW.height]);
        if !tree.needs_layout(VIEW) {
            return;
        }
    }
    panic!("el layout no se asienta");
}

type Registro = Rc<RefCell<Vec<String>>>;

struct Form {
    tree: WidgetTree,
    raiz: WidgetId,
    nombre: TextField,
    clave: TextField,
    notas: TextArea,
    guardar: WidgetId,
    log: Registro,
}

fn campo(tree: &mut WidgetTree, padre: WidgetId, texto: &str) -> TextField {
    let opts = TextFieldOpts {
        width: 200.0,
        clipboard: None,
        ..TextFieldOpts::default()
    };
    let campo = TextField::new(tree, padre, opts);
    campo.set_value(tree, texto);
    campo
}

/// Anota foco, blur y Enter de `id` con su nombre.
fn anotar(tree: &mut WidgetTree, id: WidgetId, nombre: &'static str, log: &Registro) {
    let (f, b) = (Rc::clone(log), Rc::clone(log));
    tree.add_focus_listener(
        id,
        Box::new(move |_, _| f.borrow_mut().push(format!("+{nombre}"))),
    );
    tree.add_blur_listener(
        id,
        Box::new(move |_, _| b.borrow_mut().push(format!("-{nombre}"))),
    );
}

/// Nombre, clave, notas (multilínea) y Guardar.
fn form() -> Form {
    let mut tree = WidgetTree::new();
    let raiz = caja(&mut tree, None, [VIEW.width, VIEW.height]);
    let log = Registro::default();
    let mut nombre = campo(&mut tree, raiz, "Ana");
    let mut clave = campo(&mut tree, raiz, "s3creta");
    let notas = TextArea::new(
        &mut tree,
        raiz,
        TextAreaOpts {
            width: 300.0,
            height: 120.0,
            clipboard: None,
            ..TextAreaOpts::default()
        },
    );
    notas.set_value(&mut tree, "uno\ndos");
    let guardar = caja(&mut tree, Some(raiz), [100.0, 40.0]);
    tree.set_focusable(guardar, true);
    let negocio = Rc::clone(&log);
    tree.add_key_handler(
        guardar,
        Box::new(move |_, info| {
            let enter = info.key == EngineKey::Enter;
            if enter {
                negocio.borrow_mut().push("GUARDAR".to_owned());
            }
            enter
        }),
    );
    let ids = [nombre.widget(), clave.widget(), notas.widget(), guardar];
    for (id, n) in ids.into_iter().zip(["nombre", "clave", "notas", "guardar"]) {
        anotar(&mut tree, id, n, &log);
    }
    for campo in [&mut nombre, &mut clave] {
        let cambios = Rc::clone(&log);
        campo.set_on_change(Some(Box::new(move |_| {
            cambios.borrow_mut().push("CAMBIO".to_owned())
        })));
        let envios = Rc::clone(&log);
        campo.set_on_enter(Some(Box::new(move |_| {
            envios.borrow_mut().push("ENVIO".to_owned())
        })));
    }
    let cambios = Rc::clone(&log);
    notas.set_on_change(Some(Box::new(move |_| {
        cambios.borrow_mut().push("CAMBIO".to_owned())
    })));
    frame(&mut tree);
    log.borrow_mut().clear();
    Form {
        tree,
        raiz,
        nombre,
        clave,
        notas,
        guardar,
        log,
    }
}

impl Form {
    fn orden(&self) -> [WidgetId; 4] {
        [
            self.nombre.widget(),
            self.clave.widget(),
            self.notas.widget(),
            self.guardar,
        ]
    }

    fn textos(&self) -> [String; 3] {
        [self.nombre.text(), self.clave.text(), self.notas.text()]
    }

    #[track_caller]
    fn intacto(&self) {
        assert_eq!(
            self.textos(),
            ["Ana", "s3creta", "uno\ndos"],
            "TAB no escribe"
        );
        let log = self.log.borrow();
        assert!(
            !log.iter()
                .any(|l| ["CAMBIO", "ENVIO", "GUARDAR"].contains(&l.as_str())),
            "TAB no edita, no envía ni guarda: {log:?}"
        );
    }
}

// --------------------------------------------------------------- traducción

#[test]
fn a01_tab_android_es_la_misma_tecla_que_en_escritorio() {
    let mods = KeyModifiers::default();
    let android = traducir(&tab_android(), mods, ElementState::Pressed, false);
    let escritorio = traducir(&tab_escritorio(), mods, ElementState::Pressed, false);
    assert_eq!(android.expect("pulsación").key, EngineKey::Tab);
    assert_eq!(android, escritorio, "misma tecla, mismo texto");
}

#[test]
fn a02_ctrl_tab_sin_caracter_es_tab() {
    // Con Ctrl el mapa de caracteres no da nada y el fork usa la tecla nombrada.
    let t = Tecla {
        logica: Key::Named(NamedKey::Tab),
        ..tab_android()
    };
    let info = traducir(&t, CTRL, ElementState::Pressed, false).expect("pulsación");
    assert_eq!((info.key, info.modifiers), (EngineKey::Tab, CTRL));
}

#[test]
fn a03_soltar_o_cancelar_tab_no_es_una_pulsacion() {
    // La cancelación de Android llega como un `Released`.
    for mods in [KeyModifiers::default(), SHIFT] {
        assert_eq!(
            traducir(&tab_android(), mods, ElementState::Released, false),
            None
        );
    }
}

#[test]
fn a04_mantener_tab_repite_como_en_escritorio() {
    for t in [tab_android(), tab_escritorio()] {
        let info = traducir(&t, KeyModifiers::default(), ElementState::Pressed, true);
        assert_eq!(info.expect("repetición").key, EngineKey::Tab);
    }
}

#[test]
fn a05_un_tabulador_de_otra_tecla_sigue_siendo_texto() {
    // Un teclado virtual o una macro pueden mandar '\t' sin pulsar TAB.
    let otras = [
        code(KeyCode::KeyI),
        code(KeyCode::Space),
        PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
        PhysicalKey::Unidentified(NativeKeyCode::Android(1000)),
    ];
    for fisica in otras {
        let t = Tecla {
            fisica,
            ..tab_android()
        };
        let info = traducir(&t, KeyModifiers::default(), ElementState::Pressed, false);
        assert_eq!(
            info.expect("pulsación").key,
            EngineKey::Character('\t'),
            "{fisica:?}"
        );
    }
}

#[test]
fn a06_ctrl_i_no_es_tab() {
    let info = traducir(
        &letra(KeyCode::KeyI, "i"),
        CTRL,
        ElementState::Pressed,
        false,
    );
    assert_eq!(info.expect("pulsación").key, EngineKey::Character('i'));
}

#[test]
fn a07_la_tecla_tab_reasignada_respeta_lo_que_dice_el_sistema() {
    // Escritorio con TAB reasignada a Escape o a una letra.
    let reasignadas = [
        (Key::Named(NamedKey::Escape), None, EngineKey::Escape),
        (
            Key::Character(SmolStr::new("q")),
            Some("q"),
            EngineKey::Character('q'),
        ),
    ];
    for (logica, texto, esperada) in reasignadas {
        let t = Tecla {
            logica,
            texto,
            ..tab_escritorio()
        };
        let info = traducir(&t, KeyModifiers::default(), ElementState::Pressed, false);
        assert_eq!(info.expect("pulsación").key, esperada);
    }
}

#[test]
fn a08_otros_caracteres_de_control_no_cambian() {
    for (fisica, c, esperada) in [
        (KeyCode::Enter, "\n", EngineKey::Enter),
        (KeyCode::NumpadEnter, "\n", EngineKey::Enter),
        (KeyCode::KeyH, "\u{8}", EngineKey::Character('\u{8}')),
        (KeyCode::KeyK, "\u{b}", EngineKey::Character('\u{b}')),
        (KeyCode::Space, " ", EngineKey::Character(' ')),
    ] {
        let info = traducir(
            &letra(fisica, c),
            KeyModifiers::default(),
            ElementState::Pressed,
            false,
        );
        assert_eq!(info.expect("pulsación").key, esperada, "{fisica:?}");
    }
}

#[test]
fn a09_enter_mantenido_no_se_repite_en_android() {
    let enter = letra(KeyCode::NumpadEnter, "\n");
    let repetida = traducir(&enter, KeyModifiers::default(), ElementState::Pressed, true);
    assert_eq!(repetida, None);
}

// --------------------------------------------------------------- navegación

#[test]
fn b01_tab_recorre_el_formulario_y_vuelve_al_principio() {
    let mut f = form();
    for id in f.orden().into_iter().cycle().take(9) {
        tab(&mut f.tree);
        assert_eq!(f.tree.focused(), Some(id));
        assert_eq!(f.tree.focus_origin(), Some(FocusOrigin::Keyboard));
    }
    f.intacto();
}

#[test]
fn b02_shift_tab_recorre_al_reves() {
    let mut f = form();
    for id in f.orden().into_iter().rev().cycle().take(9) {
        shift_tab(&mut f.tree);
        assert_eq!(f.tree.focused(), Some(id));
    }
    f.intacto();
}

#[test]
fn b03_cada_pulsacion_es_un_solo_cambio_de_foco() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    f.log.borrow_mut().clear();
    tab(&mut f.tree);
    assert_eq!(*f.log.borrow(), ["-nombre", "+clave"]);
    f.log.borrow_mut().clear();
    shift_tab(&mut f.tree);
    assert_eq!(*f.log.borrow(), ["-clave", "+nombre"]);
}

#[test]
fn b04_soltar_shift_antes_que_tab_no_navega_de_nuevo() {
    let mut f = form();
    f.tree.set_focus(Some(f.notas.widget()));
    let info = traducir(&tab_android(), SHIFT, ElementState::Pressed, false).expect("pulsación");
    route_key(&mut f.tree, &info);
    // El UP llega ya sin Shift.
    let up = traducir(
        &tab_android(),
        KeyModifiers::default(),
        ElementState::Released,
        false,
    );
    assert_eq!(up, None);
    assert_eq!(f.tree.focused(), Some(f.clave.widget()));
    f.intacto();
}

#[test]
fn b05_shift_sola_no_hace_nada() {
    let mut f = form();
    f.tree.set_focus(Some(f.clave.widget()));
    f.log.borrow_mut().clear();
    let shift = Tecla {
        fisica: code(KeyCode::ShiftLeft),
        logica: Key::Named(NamedKey::Shift),
        texto: None,
        android: true,
    };
    pulsar(&mut f.tree, &shift, SHIFT);
    assert!(f.log.borrow().is_empty());
    f.intacto();
}

#[test]
fn b06_sin_foco_tab_va_al_primero_y_shift_tab_al_ultimo() {
    let mut f = form();
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.nombre.widget()));
    f.tree.set_focus(None);
    shift_tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.guardar));
}

#[test]
fn b07_un_solo_control_conserva_el_foco_sin_blur() {
    let mut tree = WidgetTree::new();
    let raiz = caja(&mut tree, None, [VIEW.width, VIEW.height]);
    let solo = campo(&mut tree, raiz, "solo");
    let log = Registro::default();
    anotar(&mut tree, solo.widget(), "solo", &log);
    tab(&mut tree);
    tab(&mut tree);
    shift_tab(&mut tree);
    assert_eq!(tree.focused(), Some(solo.widget()));
    assert_eq!(*log.borrow(), ["+solo"]);
    assert_eq!(solo.text(), "solo");
}

#[test]
fn b08_sin_controles_no_pasa_nada() {
    let mut tree = WidgetTree::new();
    caja(&mut tree, None, [VIEW.width, VIEW.height]);
    assert!(!pulsar(&mut tree, &tab_android(), KeyModifiers::default()));
    assert_eq!(tree.focused(), None);
}

#[test]
fn b09_salta_ocultos_deshabilitados_y_quitados() {
    let mut f = form();
    let [nombre, clave, notas, guardar] = f.orden();
    // Oculto por un ancestro.
    let seccion = caja(&mut f.tree, Some(f.raiz), [300.0, 100.0]);
    let dentro = campo(&mut f.tree, seccion, "dentro");
    let mut oculta = f.tree.style(seccion).clone();
    oculta.display = Display::None;
    f.tree.set_style(seccion, oculta);
    f.clave.set_enabled(&mut f.tree, false);
    f.tree.remove(notas);
    f.tree.set_focus(Some(nombre));
    tab(&mut f.tree);
    assert_eq!(
        f.tree.focused(),
        Some(guardar),
        "salta clave (deshabilitada) y notas (quitada)"
    );
    tab(&mut f.tree);
    assert_eq!(
        f.tree.focused(),
        Some(nombre),
        "salta el campo de la sección oculta"
    );
    f.clave.set_enabled(&mut f.tree, true);
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(clave), "vuelve a ser elegible");
    assert_eq!(dentro.text(), "dentro");
}

#[test]
fn b10_respeta_un_control_fuera_del_orden_de_tab() {
    let mut f = form();
    let politica = FocusPolicy {
        tab_navigation: false,
        ..f.tree.focus_policy(f.clave.widget())
    };
    f.tree.set_focus_policy(f.clave.widget(), politica);
    f.tree.set_focus(Some(f.nombre.widget()));
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.notas.widget()));
}

#[test]
fn b11_la_app_puede_consumir_tab() {
    // Un editor especializado que quiere insertar tabuladores.
    let mut f = form();
    let notas = f.notas.widget();
    let visto = Rc::new(RefCell::new(Vec::new()));
    let anota = Rc::clone(&visto);
    f.tree.set_on_key(
        notas,
        Box::new(move |_, info| {
            anota.borrow_mut().push((info.key, info.text));
            info.key == EngineKey::Tab
        }),
    );
    f.tree.set_focus(Some(notas));
    assert!(pulsar(&mut f.tree, &tab_android(), KeyModifiers::default()));
    assert_eq!(f.tree.focused(), Some(notas), "consumida: no navega");
    assert_eq!(*visto.borrow(), [(EngineKey::Tab, Some('\t'))]);
    f.intacto();
}

#[test]
fn b12_un_ancestro_puede_atrapar_tab() {
    let mut f = form();
    let panel = caja(&mut f.tree, Some(f.raiz), [300.0, 200.0]);
    let a = campo(&mut f.tree, panel, "a");
    let b = campo(&mut f.tree, panel, "b");
    let (ida, idb) = (a.widget(), b.widget());
    f.tree.add_key_handler(
        panel,
        Box::new(move |tree, info| {
            if info.key != EngineKey::Tab {
                return false;
            }
            let otro = if tree.focused() == Some(ida) {
                idb
            } else {
                ida
            };
            tree.set_focus(Some(otro));
            true
        }),
    );
    f.tree.set_focus(Some(ida));
    for esperado in [idb, ida, idb] {
        tab(&mut f.tree);
        assert_eq!(f.tree.focused(), Some(esperado));
    }
    assert_eq!((a.text(), b.text()), ("a".to_owned(), "b".to_owned()));
}

#[test]
fn b13_un_blur_que_quita_el_destino_no_rompe_nada() {
    let mut f = form();
    let [nombre, clave, ..] = f.orden();
    f.tree
        .add_blur_listener(nombre, Box::new(move |tree, _| tree.remove(clave)));
    f.tree.set_focus(Some(nombre));
    tab(&mut f.tree);
    assert_ne!(f.tree.focused(), Some(clave), "ya no existe");
    tab(&mut f.tree);
    assert!(f.tree.focused().is_some(), "TAB sigue funcionando");
    assert_eq!(f.nombre.text(), "Ana");
}

#[test]
fn b14_un_blur_que_mueve_el_foco_gana_y_no_hay_segunda_navegacion() {
    let mut f = form();
    let [nombre, _, _, guardar] = f.orden();
    f.tree.add_blur_listener(
        nombre,
        Box::new(move |tree, _| tree.set_focus(Some(guardar))),
    );
    f.tree.set_focus(Some(nombre));
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(guardar));
    f.intacto();
}

#[test]
fn b15_pulsaciones_seguidas_sin_un_frame_en_medio() {
    let mut f = form();
    for _ in 0..102 {
        tab(&mut f.tree);
    }
    assert_eq!(
        f.tree.focused(),
        Some(f.clave.widget()),
        "102 = 25 vueltas y 2"
    );
    f.intacto();
}

#[test]
fn b16_un_control_que_se_quita_al_recibir_tab() {
    let mut f = form();
    let [_, clave, notas, _] = f.orden();
    f.tree.add_key_handler(
        clave,
        Box::new(move |tree, info| {
            if info.key == EngineKey::Tab {
                tree.remove(clave);
            }
            false
        }),
    );
    f.tree.set_focus(Some(clave));
    tab(&mut f.tree);
    assert!(!f.tree.contains(clave));
    let foco = f.tree.focused().expect("alguien recibe el foco");
    assert!(f.tree.contains(foco));
    f.tree.set_focus(Some(notas));
    shift_tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.nombre.widget()));
}

#[test]
fn b17_un_panel_que_se_cierra_al_perder_el_foco() {
    let mut f = form();
    let panel = caja(&mut f.tree, Some(f.raiz), [300.0, 100.0]);
    let dentro = campo(&mut f.tree, panel, "dentro");
    f.tree
        .add_blur_listener(dentro.widget(), Box::new(move |tree, _| tree.remove(panel)));
    f.tree.set_focus(Some(dentro.widget()));
    tab(&mut f.tree);
    assert!(!f.tree.contains(panel));
    assert_eq!(f.tree.focused(), Some(f.nombre.widget()), "da la vuelta");
    f.intacto();
}

#[test]
fn b18_shift_no_queda_trabada_al_perder_la_ventana() {
    // El fork avisa sin modificadores al perder el foco aunque no llegue el UP.
    let mut f = form();
    let mut kb = KeyboardState::new();
    let t = tab_android();
    let pulsa = |kb: &KeyboardState, tree: &mut WidgetTree| {
        let raw = RawKey {
            state: ElementState::Pressed,
            repeat: false,
            physical_key: t.fisica,
            logical_key: &t.logica,
            text: t.texto,
            android: true,
        };
        route_key(tree, &kb.translate(&raw).expect("pulsación"));
    };
    kb.set_modifiers(SHIFT);
    f.tree.set_focus(Some(f.notas.widget()));
    pulsa(&kb, &mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.clave.widget()));
    kb.set_modifiers(KeyModifiers::default());
    pulsa(&kb, &mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.notas.widget()));
}

// ------------------------------------------------------------- los editores

#[test]
fn c01_en_multilinea_navega_y_enter_sigue_haciendo_saltos() {
    let mut f = form();
    f.tree.set_focus(Some(f.notas.widget()));
    pulsar(
        &mut f.tree,
        &letra(KeyCode::Enter, "\n"),
        KeyModifiers::default(),
    );
    assert_eq!(f.notas.text().matches('\n').count(), 2);
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.guardar));
    assert!(!f.notas.text().contains('\t'));
}

#[test]
fn c02_no_reemplaza_el_texto_seleccionado() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    f.nombre.set_selection(&mut f.tree, 0, 3);
    f.tree.set_focus(Some(f.notas.widget()));
    f.notas.set_selection(&mut f.tree, 0, 7);
    tab(&mut f.tree);
    f.tree.set_focus(Some(f.nombre.widget()));
    f.nombre.set_selection(&mut f.tree, 0, 3);
    tab(&mut f.tree);
    f.intacto();
}

#[test]
fn c03_no_escribe_en_uno_de_solo_lectura_y_sale_de_el() {
    let mut f = form();
    f.clave.set_editable(&mut f.tree, false);
    f.tree.set_focus(Some(f.clave.widget()));
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.notas.widget()));
    f.intacto();
}

#[test]
fn c04_un_tabulador_que_no_es_la_tecla_se_conserva_como_texto() {
    // Pegar, el teclado virtual, el modelo y la restauración no pasan por la
    // tecla: conservan el tabulador y no mueven el foco.
    let mut f = form();
    let notas = f.notas.widget();
    f.notas.set_value(&mut f.tree, "a\tb");
    assert_eq!(f.tree.focused(), None, "un valor no mueve el foco");
    f.tree.set_focus(Some(notas));
    f.notas.set_selection(&mut f.tree, 3, 3);
    assert!(f.tree.dispatch_ime(&ImeEvent::Commit("\tc".to_owned())));
    assert_eq!(
        f.notas.text(),
        "a\tb\tc",
        "el teclado virtual escribe lo que manda"
    );
    f.notas.insert_text(&mut f.tree, "\td");
    assert_eq!(f.notas.text(), "a\tb\tc\td");
    assert_eq!(f.tree.focused(), Some(notas), "nada de esto navega");
    tab(&mut f.tree);
    assert_eq!(
        f.notas.text(),
        "a\tb\tc\td",
        "ni la tecla borra los que había"
    );
    assert_eq!(f.tree.focused(), Some(f.guardar));
}

#[test]
fn c05_confirma_la_composicion_y_navega() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    assert!(f.tree.dispatch_ime(&ImeEvent::Preedit {
        text: "ñandú".to_owned(),
        cursor: Some((7, 7)),
    }));
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.clave.widget()));
    assert_eq!(
        f.nombre.text(),
        "Anañandú",
        "lo compuesto queda, sin tabulador"
    );
    assert!(f.nombre.state().borrow().preedit().is_none());
    assert_eq!(f.clave.text(), "s3creta", "y no pasa al campo siguiente");
}

#[test]
fn c06_vacio_emojis_y_diez_mil_caracteres() {
    let largo = "ñ€🙂 ".repeat(2500);
    for texto in ["", "👩‍👩‍👧‍👦 Ágil", largo.as_str()] {
        let mut f = form();
        f.nombre.set_value(&mut f.tree, texto);
        f.tree.set_focus(Some(f.nombre.widget()));
        tab(&mut f.tree);
        assert_eq!(f.tree.focused(), Some(f.clave.widget()));
        shift_tab(&mut f.tree);
        assert_eq!(f.tree.focused(), Some(f.nombre.widget()));
        assert_eq!(f.nombre.text(), texto);
    }
}

#[test]
fn c07_ctrl_a_selecciona_y_no_escribe() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    pulsar(&mut f.tree, &letra(KeyCode::KeyA, "a"), CTRL);
    assert_eq!(f.nombre.selection_range(), Some(0..3));
    pulsar(&mut f.tree, &letra(KeyCode::KeyI, "i"), CTRL);
    f.intacto();
    assert_eq!(
        f.tree.focused(),
        Some(f.nombre.widget()),
        "Ctrl+I no navega"
    );
}

#[test]
fn c08_lo_escrito_despues_va_al_campo_nuevo() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    tab(&mut f.tree);
    pulsar(
        &mut f.tree,
        &letra(KeyCode::KeyX, "x"),
        KeyModifiers::default(),
    );
    assert_eq!(f.textos(), ["Ana", "s3cretax", "uno\ndos"]);
}

// ---------------------------------------------------- teclado y visibilidad

fn con_teclado(tree: &mut WidgetTree, visible: bool) {
    tree.set_ime_keyboard_inset(if visible { TECLADO } else { 0.0 });
    tree.set_keyboard_visible_reported(visible);
    frame(tree);
}

#[test]
fn d01_con_el_teclado_abierto_sigue_pedido_en_cada_editor() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    con_teclado(&mut f.tree, true);
    for id in [f.clave.widget(), f.notas.widget()] {
        tab(&mut f.tree);
        assert_eq!(
            f.tree.ime_active(),
            Some(id),
            "pasa de un editor al otro sin cerrarse"
        );
    }
}

#[test]
fn d02_cerrado_a_mano_tab_no_lo_reabre() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    con_teclado(&mut f.tree, true);
    con_teclado(&mut f.tree, false);
    assert_eq!(f.tree.ime_active(), None, "precondición: P077");
    // Vuelta completa: pasa por el botón y por la envoltura.
    for _ in 0..5 {
        tab(&mut f.tree);
        assert_eq!(f.tree.ime_active(), None, "en {:?}", f.tree.focused());
    }
    shift_tab(&mut f.tree);
    assert_eq!(f.tree.ime_active(), None);
    f.intacto();
}

#[test]
fn d03_cerrado_a_mano_un_foco_pedido_o_un_toque_lo_abren() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    con_teclado(&mut f.tree, true);
    con_teclado(&mut f.tree, false);
    tab(&mut f.tree);
    // El toque en el editor enfocado y `EditorRef::focus()` son intenciones nuevas.
    f.tree.set_ime_active(f.clave.widget(), true);
    assert_eq!(f.tree.ime_active(), Some(f.clave.widget()), "toque");
    con_teclado(&mut f.tree, true);
    con_teclado(&mut f.tree, false);
    tab(&mut f.tree);
    f.tree.set_focus(Some(f.nombre.widget()));
    assert_eq!(
        f.tree.ime_active(),
        Some(f.nombre.widget()),
        "foco pedido por la app"
    );
}

#[test]
fn d04_si_el_teclado_reaparece_con_un_boton_enfocado_no_lo_pide_el_boton() {
    let mut f = form();
    f.tree.set_focus(Some(f.notas.widget()));
    con_teclado(&mut f.tree, true);
    con_teclado(&mut f.tree, false);
    tab(&mut f.tree);
    assert_eq!(f.tree.focused(), Some(f.guardar));
    con_teclado(&mut f.tree, true);
    assert_eq!(f.tree.ime_active(), None);
}

#[test]
fn d05_la_trampa_de_un_dialogo_tampoco_lo_reabre() {
    let mut f = form();
    let panel = caja(&mut f.tree, Some(f.raiz), [300.0, 200.0]);
    let (a, b) = (
        campo(&mut f.tree, panel, "a"),
        campo(&mut f.tree, panel, "b"),
    );
    let idb = b.widget();
    f.tree.add_key_handler(
        panel,
        Box::new(move |tree, info| {
            let es_tab = info.key == EngineKey::Tab;
            if es_tab {
                tree.set_focus(Some(idb));
            }
            es_tab
        }),
    );
    f.tree.set_focus(Some(a.widget()));
    con_teclado(&mut f.tree, true);
    con_teclado(&mut f.tree, false);
    tab(&mut f.tree);
    assert_eq!((f.tree.focused(), f.tree.ime_active()), (Some(idb), None));
    // Fuera de la pulsación, el mismo `set_focus` sí lo pide.
    f.tree.set_focus(Some(a.widget()));
    assert_eq!(f.tree.ime_active(), Some(a.widget()));
}

#[test]
fn d12_un_panico_en_un_callback_no_deja_marcado_el_tab() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    con_teclado(&mut f.tree, true);
    con_teclado(&mut f.tree, false);
    let nombre = f.nombre.widget();
    f.tree
        .set_on_key(nombre, Box::new(|_, _| panic!("callback de la app")));
    let info = traducir(
        &tab_android(),
        KeyModifiers::default(),
        ElementState::Pressed,
        false,
    )
    .expect("pulsación");
    let panico = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        route_key(&mut f.tree, &info)
    }));
    assert!(panico.is_err(), "el pánico llega a quien rutea");
    f.tree.set_focus(Some(f.clave.widget()));
    assert_eq!(
        f.tree.ime_active(),
        Some(f.clave.widget()),
        "un foco pedido abre el teclado"
    );
}

/// `[arriba, abajo]` del widget en la ventana.
fn banda(tree: &WidgetTree, id: WidgetId) -> [f32; 2] {
    let alto = tree.layout(id).expect("layout").size.height;
    let y = tree.absolute_origin(id)[1];
    [y, y + alto]
}

#[test]
fn d06_el_editor_alcanzado_queda_a_la_vista_en_scrolls_anidados() {
    for teclado in [false, true] {
        let mut tree = WidgetTree::new();
        let raiz = scroll(&mut tree, None, [VIEW.width, VIEW.height]);
        let primero = campo(&mut tree, raiz, "a");
        caja(&mut tree, Some(raiz), [10.0, 900.0]);
        let dentro = scroll(&mut tree, Some(raiz), [300.0, 200.0]);
        caja(&mut tree, Some(dentro), [10.0, 700.0]);
        let hondo = campo(&mut tree, dentro, "b");
        caja(&mut tree, Some(dentro), [10.0, 700.0]);
        caja(&mut tree, Some(raiz), [10.0, 900.0]);
        let ultimo = campo(&mut tree, raiz, "c");
        frame(&mut tree);
        tree.set_focus(Some(primero.widget()));
        if teclado {
            con_teclado(&mut tree, true);
        }
        let fondo = if teclado {
            VIEW.height - TECLADO
        } else {
            VIEW.height
        };
        for (vuelta, id) in [hondo.widget(), ultimo.widget(), primero.widget()]
            .into_iter()
            .enumerate()
        {
            tab(&mut tree);
            assert_eq!(tree.focused(), Some(id));
            frame(&mut tree);
            let [arriba, abajo] = banda(&tree, id);
            assert!(
                arriba >= -0.5 && abajo <= fondo + 0.5,
                "teclado={teclado} vuelta={vuelta}: {arriba}..{abajo} fuera de 0..{fondo}"
            );
        }
    }
}

#[test]
fn d10_un_boton_alcanzado_con_tab_tambien_queda_a_la_vista() {
    // Con el layout quieto y con uno pendiente por el blur del campo anterior.
    for pendiente in [false, true] {
        let mut tree = WidgetTree::new();
        let raiz = scroll(&mut tree, None, [VIEW.width, VIEW.height]);
        let a = campo(&mut tree, raiz, "a");
        let aviso = caja(&mut tree, Some(raiz), [300.0, 0.0]);
        caja(&mut tree, Some(raiz), [10.0, 900.0]);
        let dentro = scroll(&mut tree, Some(raiz), [300.0, 200.0]);
        caja(&mut tree, Some(dentro), [10.0, 700.0]);
        let boton = caja(&mut tree, Some(dentro), [100.0, 40.0]);
        tree.set_focusable(boton, true);
        caja(&mut tree, Some(raiz), [10.0, 900.0]);
        if pendiente {
            tree.add_blur_listener(
                a.widget(),
                Box::new(move |tree, _| {
                    tree.set_style(aviso, estilo(FlexDirection::Column, [300.0, 250.0]));
                }),
            );
        }
        frame(&mut tree);
        tree.set_focus(Some(a.widget()));
        frame(&mut tree);
        tab(&mut tree);
        frame(&mut tree);
        assert_eq!(tree.focused(), Some(boton));
        let [arriba, abajo] = banda(&tree, boton);
        assert!(
            arriba >= -0.5 && abajo <= VIEW.height + 0.5,
            "pendiente={pendiente}: {arriba}..{abajo}"
        );
        // Después manda el usuario: un layout posterior no lo trae de vuelta.
        tree.set_scroll_offset(raiz, [0.0, 0.0]);
        let mut scene = crate::scene::Scene::new();
        tree.build_scene(&mut scene);
        tree.set_style(aviso, estilo(FlexDirection::Column, [300.0, 10.0]));
        frame(&mut tree);
        assert_eq!(tree.scroll_offset(raiz), [0.0, 0.0]);
    }
}

#[test]
fn d11_enfocar_un_boton_sin_tab_no_mueve_la_pagina() {
    let mut tree = WidgetTree::new();
    let raiz = scroll(&mut tree, None, [VIEW.width, VIEW.height]);
    caja(&mut tree, Some(raiz), [10.0, 900.0]);
    let boton = caja(&mut tree, Some(raiz), [100.0, 40.0]);
    tree.set_focusable(boton, true);
    frame(&mut tree);
    tree.set_focus(Some(boton));
    frame(&mut tree);
    assert_eq!(tree.scroll_offset(raiz), [0.0, 0.0]);
}

#[test]
fn d07_tab_a_un_campo_visible_no_mueve_la_pagina() {
    let mut tree = WidgetTree::new();
    let raiz = scroll(&mut tree, None, [VIEW.width, VIEW.height]);
    caja(&mut tree, Some(raiz), [10.0, 300.0]);
    let a = campo(&mut tree, raiz, "a");
    let b = campo(&mut tree, raiz, "b");
    caja(&mut tree, Some(raiz), [10.0, 900.0]);
    frame(&mut tree);
    tree.set_scroll_offset(raiz, [0.0, 100.0]);
    tree.set_focus(Some(a.widget()));
    frame(&mut tree);
    let antes = tree.scroll_offset(raiz);
    tab(&mut tree);
    frame(&mut tree);
    assert_eq!(tree.focused(), Some(b.widget()));
    assert_eq!(tree.scroll_offset(raiz), antes);
}

#[test]
fn d08_un_error_que_aparece_en_el_blur_no_tapa_el_destino() {
    let mut tree = WidgetTree::new();
    let raiz = scroll(&mut tree, None, [VIEW.width, VIEW.height]);
    caja(&mut tree, Some(raiz), [10.0, 500.0]);
    let a = campo(&mut tree, raiz, "a");
    let aviso = caja(&mut tree, Some(raiz), [300.0, 0.0]);
    let b = campo(&mut tree, raiz, "b");
    caja(&mut tree, Some(raiz), [10.0, 900.0]);
    tree.add_blur_listener(
        a.widget(),
        Box::new(move |tree, _| {
            tree.set_style(aviso, estilo(FlexDirection::Column, [300.0, 200.0]))
        }),
    );
    frame(&mut tree);
    tree.set_focus(Some(a.widget()));
    frame(&mut tree);
    tab(&mut tree);
    frame(&mut tree);
    let [arriba, abajo] = banda(&tree, b.widget());
    assert!(
        arriba >= -0.5 && abajo <= VIEW.height + 0.5,
        "{arriba}..{abajo}"
    );
    assert_eq!((a.text(), b.text()), ("a".to_owned(), "b".to_owned()));
}

#[test]
fn d09_tab_no_calcula_layout_si_nada_cambia_de_tamano() {
    let mut f = form();
    f.tree.set_focus(Some(f.nombre.widget()));
    frame(&mut f.tree);
    tab(&mut f.tree);
    assert!(
        !f.tree.needs_layout(VIEW),
        "mover el foco no recalcula el layout"
    );
}
