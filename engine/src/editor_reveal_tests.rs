//! P076: qué desplaza un editor cuando revela su cursor.
//!
//! El scroll INTERNO del editor puede ajustarse siempre; el de los ANCESTROS
//! solo se mueve por el editor con foco. La página es un scroller vertical con
//! el editor fuera de la vista, como un formulario largo.

use std::time::Instant;

use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use crate::taffy::prelude::{FlexDirection, Size, Style, length, percent};
use crate::text_area::{TextArea, TextAreaHeightMode, TextAreaOpts};
use crate::text_field::{TextField, TextFieldOpts};
use crate::tree::{Paint, RevealOptions, WidgetId, WidgetTree};

const VIEW: [f32; 2] = [400.0, 600.0];
const POS: f32 = 300.0;

fn caja(ancho: Option<f32>, alto: f32) -> Style {
    Style {
        size: Size {
            width: ancho.map_or(percent(1.0), length),
            height: length(alto),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

fn columna(alto: Option<f32>) -> Style {
    let mut style = Style {
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        ..Style::default()
    };
    style.size.width = percent(1.0);
    if let Some(alto) = alto {
        style.size.height = length(alto);
    }
    style
}

fn relleno(tree: &mut WidgetTree, padre: WidgetId, alto: f32) {
    tree.create_widget(Some(padre), caja(None, alto), Paint::None);
}

/// Página con scroll vertical; el contenido lo agrega cada prueba.
fn pagina() -> (WidgetTree, WidgetId) {
    let mut tree = WidgetTree::new();
    let mut style = columna(Some(VIEW[1]));
    style.size.width = length(VIEW[0]);
    let root = tree.create_widget(None, style, Paint::None);
    tree.set_scrollable(root, true);
    (tree, root)
}

fn frame(tree: &mut WidgetTree) {
    let size = Size {
        width: VIEW[0],
        height: VIEW[1],
    };
    if tree.needs_layout(size) {
        let root = tree.root().expect("raíz");
        assert!(tree.compute_layout(root, size));
        let _ = tree.run_post_layout_hooks();
    }
    tree.run_ime_avoidance_post_layout_for_test(VIEW);
}

fn y(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.scroll_offset(id)[1]
}

fn area_opts() -> TextAreaOpts {
    TextAreaOpts {
        width: 300.0,
        height: 120.0,
        clipboard: None,
        ..TextAreaOpts::default()
    }
}

fn campo_opts() -> TextFieldOpts {
    TextFieldOpts {
        width: 200.0,
        clipboard: None,
        ..TextFieldOpts::default()
    }
}

/// 1200 px de contenido, el editor y otros 1200 px.
fn con_area() -> (WidgetTree, WidgetId, TextArea) {
    let (mut tree, root) = pagina();
    relleno(&mut tree, root, 1200.0);
    let area = TextArea::new(&mut tree, root, area_opts());
    relleno(&mut tree, root, 1200.0);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    frame(&mut tree);
    assert_eq!(y(&tree, root), POS, "precondición");
    (tree, root, area)
}

fn con_campo() -> (WidgetTree, WidgetId, TextField) {
    let (mut tree, root) = pagina();
    relleno(&mut tree, root, 1200.0);
    let campo = TextField::new(&mut tree, root, campo_opts());
    relleno(&mut tree, root, 1200.0);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    frame(&mut tree);
    assert_eq!(y(&tree, root), POS, "precondición");
    (tree, root, campo)
}

/// Corre varios frames y exige la misma posición en todos.
fn quieta(tree: &mut WidgetTree, scroller: WidgetId, esperado: f32, que: &str) {
    for n in 0..4 {
        frame(tree);
        assert_eq!(y(tree, scroller), esperado, "{que}: frame {n}");
    }
}

fn largo() -> String {
    (0..40).map(|n| format!("renglón {n}\n")).collect()
}

fn tecla(c: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(c),
        text: Some(c),
        modifiers: KeyModifiers::default(),
    }
}

/// ¿Se ve en la página alguna parte del editor?
fn a_la_vista(tree: &WidgetTree, id: WidgetId) -> bool {
    let rect = tree.absolute_rect(id).expect("layout");
    rect[1] < VIEW[1] && rect[1] + rect[3] > 0.0
}

// --------------------------------------------------------- TextArea sin foco

#[test]
fn a01_montar_y_sincronizar_no_mueve_la_pagina() {
    let (mut tree, root) = pagina();
    relleno(&mut tree, root, 1200.0);
    let area = TextArea::new(&mut tree, root, area_opts());
    area.sync_visuals(&mut tree);
    relleno(&mut tree, root, 1200.0);
    quieta(&mut tree, root, 0.0, "montaje");
}

#[test]
fn a02_texto_nuevo_no_mueve_la_pagina() {
    let (mut tree, root, area) = con_area();
    for texto in ["corto", "", "uno\ndos\ntres", "👩‍👩‍👧 e\u{301} ñandú", &largo()] {
        area.set_value(&mut tree, texto);
        quieta(&mut tree, root, POS, texto);
    }
}

#[test]
fn a03_cursor_y_seleccion_no_mueven_la_pagina() {
    let (mut tree, root, area) = con_area();
    area.set_value(&mut tree, &largo());
    let fin = area.text().chars().count();
    for (ancla, cursor) in [(0, 0), (fin, fin), (3, 40), (40, 3), (0, fin)] {
        area.set_selection(&mut tree, ancla, cursor);
        quieta(&mut tree, root, POS, "selección");
    }
    area.select_all(&mut tree);
    quieta(&mut tree, root, POS, "seleccionar todo");
    area.clear_selection(&mut tree);
    quieta(&mut tree, root, POS, "quitar selección");
    area.insert_text(&mut tree, "más");
    quieta(&mut tree, root, POS, "insertar");
}

#[test]
fn a04_el_scroll_interno_si_se_ajusta() {
    let (mut tree, root, area) = con_area();
    area.set_value(&mut tree, &largo());
    frame(&mut tree);
    let fondo = y(&tree, area.widget());
    assert!(
        fondo > 0.0,
        "el final del texto queda a la vista en el editor"
    );
    area.set_caret(&mut tree, 0);
    area.sync_visuals(&mut tree);
    let _ = tree.compute_layout(
        root,
        Size {
            width: VIEW[0],
            height: VIEW[1],
        },
    );
    let _ = tree.run_post_layout_hooks();
    assert!(y(&tree, area.widget()) < fondo, "vuelve hacia el cursor");
    assert_eq!(y(&tree, root), POS);
}

#[test]
fn a05_cambiar_tamano_no_mueve_la_pagina() {
    for modo in [
        TextAreaHeightMode::Fixed,
        TextAreaHeightMode::Content,
        TextAreaHeightMode::Auto {
            min_height: 40.0,
            max_height: Some(200.0),
        },
    ] {
        let (mut tree, root, area) = con_area();
        area.set_height_mode(&mut tree, modo);
        area.set_value(
            &mut tree,
            "palabras que se reparten en renglones distintos según el ancho",
        );
        frame(&mut tree);
        tree.set_scroll_offset(root, [0.0, POS]);
        frame(&mut tree);
        let mut style = tree.style(area.widget()).clone();
        style.size.width = length(120.0);
        tree.set_style(area.widget(), style);
        quieta(&mut tree, root, POS, "ancho");
        area.set_font_size(&mut tree, 28.0);
        quieta(&mut tree, root, POS, "letra");
        area.set_padding(&mut tree, 20.0, 20.0);
        quieta(&mut tree, root, POS, "padding");
    }
}

#[test]
fn a06_colores_y_placeholder_no_mueven_la_pagina() {
    let (mut tree, root, area) = con_area();
    area.set_backgrounds(&mut tree, [0.1, 0.2, 0.3, 1.0], [0.3, 0.2, 0.1, 1.0]);
    area.set_text_color(&mut tree, [1.0, 0.0, 0.0, 1.0]);
    area.set_placeholder(&mut tree, "Escribí una nota");
    area.sync_visuals(&mut tree);
    relleno(&mut tree, root, 10.0);
    quieta(&mut tree, root, POS, "aspecto");
}

#[test]
fn a07_deshabilitada_y_solo_lectura_no_mueven_la_pagina() {
    let (mut tree, root, area) = con_area();
    area.set_enabled(&mut tree, false);
    area.set_value(&mut tree, &largo());
    quieta(&mut tree, root, POS, "deshabilitada");
    area.set_enabled(&mut tree, true);
    area.set_editable(&mut tree, false);
    area.set_value(&mut tree, "otro texto");
    quieta(&mut tree, root, POS, "solo lectura");
}

#[test]
fn a08_oculta_y_mostrada_no_mueve_la_pagina() {
    let (mut tree, root, area) = con_area();
    let visible = tree.style(area.widget()).clone();
    let mut oculta = visible.clone();
    oculta.display = crate::taffy::Display::None;
    tree.set_style(area.widget(), oculta);
    area.set_value(&mut tree, &largo());
    quieta(&mut tree, root, POS, "oculta");
    tree.set_style(area.widget(), visible);
    quieta(&mut tree, root, POS, "mostrada");
}

#[test]
fn a09_con_teclado_de_otro_editor_no_mueve_la_pagina() {
    let (mut tree, root, area) = con_area();
    let campo = TextField::new(&mut tree, root, campo_opts());
    frame(&mut tree);
    tree.set_focus(Some(campo.widget()));
    tree.set_ime_keyboard_inset_for_test(250.0);
    frame(&mut tree);
    let fija = y(&tree, root);
    area.set_value(&mut tree, &largo());
    quieta(&mut tree, root, fija, "otro editor con teclado");
}

// ------------------------------------------------------- TextArea con foco

#[test]
fn b01_enfocar_lleva_la_pagina_al_cursor() {
    let (mut tree, root, area) = con_area();
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    assert!(y(&tree, root) > POS);
    assert!(a_la_vista(&tree, area.widget()));
}

#[test]
fn b02_escribir_con_foco_vuelve_al_cursor() {
    let (mut tree, root, area) = con_area();
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, 0.0]);
    quieta(&mut tree, root, 0.0, "el usuario manda mientras no edite");
    assert!(area.handle_key(&mut tree, &tecla('a')));
    frame(&mut tree);
    assert!(a_la_vista(&tree, area.widget()));
}

#[test]
fn b03_texto_y_cursor_de_la_app_con_foco_se_ven() {
    let (mut tree, root, area) = con_area();
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    for paso in 0..3 {
        tree.set_scroll_offset(root, [0.0, 0.0]);
        match paso {
            0 => area.set_value(&mut tree, "texto de la app"),
            1 => area.set_caret(&mut tree, 2),
            _ => area.insert_text(&mut tree, "x"),
        }
        relleno(&mut tree, root, 1.0);
        frame(&mut tree);
        assert!(a_la_vista(&tree, area.widget()), "paso {paso}");
    }
}

#[test]
fn b04_perder_el_foco_antes_del_layout_no_mueve_la_pagina() {
    let (mut tree, root, area) = con_area();
    relleno(&mut tree, root, 1.0); // layout sucio
    tree.set_focus(Some(area.widget()));
    area.set_value(&mut tree, &largo());
    tree.set_focus(None);
    quieta(&mut tree, root, POS, "foco perdido");
}

#[test]
fn b05_preparar_sin_foco_y_enfocar_despues_revela() {
    let (mut tree, root, area) = con_area();
    area.set_value(&mut tree, "preparado");
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    assert!(y(&tree, root) > POS);
    assert!(a_la_vista(&tree, area.widget()));
}

#[test]
fn b06_con_teclado_el_campo_activo_no_queda_tapado() {
    let (mut tree, root, area) = con_area();
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    tree.set_ime_keyboard_inset_for_test(300.0);
    for _ in 0..3 {
        frame(&mut tree);
    }
    let rect = tree.absolute_rect(area.widget()).expect("layout");
    assert!(rect[1] < VIEW[1] - 300.0, "tapado: {rect:?}");
    assert!(y(&tree, root) > POS);
}

// --------------------------------------------------------------- TextField

#[test]
fn c01_campo_con_seleccion_no_mueve_la_pagina() {
    let (mut tree, root, campo) = con_campo();
    campo.set_value(&mut tree, "Avenida Siempreviva 742");
    for (ancla, cursor) in [(0, 7), (7, 0), (0, 23)] {
        campo.set_selection(&mut tree, ancla, cursor);
        relleno(&mut tree, root, 1.0);
        quieta(&mut tree, root, POS, "selección");
    }
    campo.select_all(&mut tree);
    quieta(&mut tree, root, POS, "seleccionar todo");
}

#[test]
fn c02_campo_sin_seleccion_no_mueve_la_pagina() {
    let (mut tree, root, campo) = con_campo();
    for texto in ["", "corto", "👩‍👩‍👧 e\u{301}", &"largo ".repeat(60)] {
        campo.set_value(&mut tree, texto);
        quieta(&mut tree, root, POS, texto);
        campo.set_caret(&mut tree, 0);
        quieta(&mut tree, root, POS, "cursor");
    }
    campo.insert_text(&mut tree, "x");
    campo.sync_visuals(&mut tree);
    quieta(&mut tree, root, POS, "insertar");
}

#[test]
fn c03_el_scroll_horizontal_interno_sigue_a_la_seleccion() {
    let (mut tree, root, campo) = con_campo();
    let texto = "palabra ".repeat(40);
    let fin = texto.chars().count();
    campo.set_value(&mut tree, &texto);
    campo.set_selection(&mut tree, fin - 5, fin);
    quieta(&mut tree, root, POS, "selección al final");
    assert!(tree.scroll_offset(campo.widget())[0] > 0.0);
}

#[test]
fn c04_escribir_en_el_campo_con_foco_lo_muestra() {
    let (mut tree, root, campo) = con_campo();
    tree.set_focus(Some(campo.widget()));
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, 0.0]);
    frame(&mut tree);
    assert!(tree.invoke_on_key(campo.widget(), &tecla('a')));
    frame(&mut tree);
    assert!(a_la_vista(&tree, campo.widget()));
}

#[test]
fn c05_campo_que_pierde_el_foco_antes_del_layout() {
    let (mut tree, root, campo) = con_campo();
    relleno(&mut tree, root, 1.0);
    tree.set_focus(Some(campo.widget()));
    campo.set_value(&mut tree, "Gómez");
    campo.select_all(&mut tree);
    tree.set_focus(None);
    quieta(&mut tree, root, POS, "foco perdido");
}

/// Enfoca el editor, aparta la página como el usuario y devuelve el árbol.
fn apartada(tree: &mut WidgetTree, root: WidgetId, editor: WidgetId) {
    tree.set_focus(Some(editor));
    frame(tree);
    tree.note_user_interaction();
    tree.set_scroll_offset(root, [0.0, POS]);
    frame(tree);
    assert_eq!(y(tree, root), POS, "precondición");
    assert_eq!(tree.focused(), Some(editor));
}

#[test]
fn c06_perder_y_recuperar_la_ventana_no_mueve_la_pagina() {
    // Pausar la Activity, un diálogo del sistema o cambiar de app.
    let (mut tree, root, campo) = con_campo();
    apartada(&mut tree, root, campo.widget());
    for activa in [false, true, false, true] {
        tree.set_window_active(activa, Instant::now());
        quieta(&mut tree, root, POS, "campo");
    }
    let (mut tree, root, area) = con_area();
    apartada(&mut tree, root, area.widget());
    for activa in [false, true, false, true] {
        tree.set_window_active(activa, Instant::now());
        quieta(&mut tree, root, POS, "área");
    }
}

#[test]
fn c07_cambiar_el_aspecto_con_foco_no_mueve_la_pagina() {
    // Un cambio de tema mientras se lee otra parte.
    let (mut tree, root, campo) = con_campo();
    campo.set_value(&mut tree, "Rosario");
    apartada(&mut tree, root, campo.widget());
    let (claro, oscuro) = ([0.9, 0.9, 0.9, 1.0], [0.1, 0.1, 0.1, 1.0]);
    campo.set_text_color(&mut tree, claro);
    quieta(&mut tree, root, POS, "color del texto");
    campo.set_placeholder(&mut tree, "Ciudad");
    campo.set_placeholder_color(&mut tree, claro);
    quieta(&mut tree, root, POS, "placeholder");
    campo.set_backgrounds(&mut tree, claro, oscuro);
    quieta(&mut tree, root, POS, "fondo");
    campo.set_font_size(&mut tree, 22.0);
    campo.set_padding(&mut tree, 14.0);
    quieta(&mut tree, root, POS, "tamaño");
}

// -------------------------------------------------------- scrolls anidados

/// Tres scrollers verticales anidados con el editor en el más interno.
fn anidada() -> (WidgetTree, [WidgetId; 3], TextArea) {
    let (mut tree, root) = pagina();
    relleno(&mut tree, root, 100.0);
    let medio = tree.create_widget(Some(root), columna(Some(400.0)), Paint::None);
    tree.set_scrollable(medio, true);
    relleno(&mut tree, medio, 350.0);
    let dentro = tree.create_widget(Some(medio), columna(Some(200.0)), Paint::None);
    tree.set_scrollable(dentro, true);
    relleno(&mut tree, dentro, 300.0);
    let area = TextArea::new(&mut tree, dentro, area_opts());
    relleno(&mut tree, dentro, 300.0);
    relleno(&mut tree, medio, 500.0);
    relleno(&mut tree, root, 900.0);
    frame(&mut tree);
    for (id, pos) in [(root, 50.0), (medio, 40.0), (dentro, 30.0)] {
        tree.set_scroll_offset(id, [0.0, pos]);
    }
    frame(&mut tree);
    (tree, [root, medio, dentro], area)
}

#[test]
fn d01_tres_niveles_sin_foco_ninguno_se_mueve() {
    let (mut tree, niveles, area) = anidada();
    area.set_value(&mut tree, &largo());
    area.set_selection(&mut tree, 60, 5);
    for _ in 0..4 {
        frame(&mut tree);
        assert_eq!(niveles.map(|id| y(&tree, id)), [50.0, 40.0, 30.0]);
    }
}

#[test]
fn d02_tres_niveles_con_foco_todos_ayudan() {
    let (mut tree, niveles, area) = anidada();
    tree.set_focus(Some(area.widget()));
    area.set_value(&mut tree, "hola");
    frame(&mut tree);
    let ahora = niveles.map(|id| y(&tree, id));
    assert!(ahora[1] > 40.0 && ahora[2] > 30.0, "{ahora:?}");
    assert!(a_la_vista(&tree, area.widget()));
}

#[test]
fn d03_pagina_en_dos_ejes_conserva_ambos() {
    let (mut tree, root) = pagina();
    tree.create_widget(Some(root), caja(Some(1500.0), 1200.0), Paint::None);
    let fila = tree.create_widget(Some(root), caja(Some(1500.0), 200.0), Paint::None);
    tree.create_widget(Some(fila), caja(Some(900.0), 10.0), Paint::None);
    let area = TextArea::new(&mut tree, fila, area_opts());
    let campo = TextField::new(&mut tree, fila, campo_opts());
    relleno(&mut tree, root, 1200.0);
    frame(&mut tree);
    tree.set_scroll_offset(root, [120.0, POS]);
    frame(&mut tree);
    assert_eq!(tree.scroll_offset(root), [120.0, POS], "precondición");
    area.set_value(&mut tree, &largo());
    campo.set_value(&mut tree, "Rosario");
    campo.set_selection(&mut tree, 0, 7);
    for _ in 0..4 {
        frame(&mut tree);
        assert_eq!(tree.scroll_offset(root), [120.0, POS]);
    }
}

#[test]
fn d04_dos_listas_hermanas_son_independientes() {
    let (mut tree, root) = pagina();
    let mut listas = Vec::new();
    for _ in 0..2 {
        let lista = tree.create_widget(Some(root), columna(Some(250.0)), Paint::None);
        tree.set_scrollable(lista, true);
        relleno(&mut tree, lista, 600.0);
        let area = TextArea::new(&mut tree, lista, area_opts());
        relleno(&mut tree, lista, 600.0);
        listas.push((lista, area));
    }
    frame(&mut tree);
    tree.set_scroll_offset(listas[0].0, [0.0, 70.0]);
    tree.set_scroll_offset(listas[1].0, [0.0, 90.0]);
    frame(&mut tree);
    for (_, area) in &listas {
        area.set_value(&mut tree, &largo());
    }
    for _ in 0..4 {
        frame(&mut tree);
        assert_eq!([y(&tree, listas[0].0), y(&tree, listas[1].0)], [70.0, 90.0]);
    }
    tree.set_focus(Some(listas[1].1.widget()));
    frame(&mut tree);
    assert_eq!(y(&tree, listas[0].0), 70.0, "solo se mueve la del foco");
    assert!(y(&tree, listas[1].0) > 90.0);
}

#[test]
fn d05_muchos_editores_a_la_vez() {
    let (mut tree, root) = pagina();
    let mut areas = Vec::new();
    for _ in 0..10 {
        relleno(&mut tree, root, 200.0);
        areas.push(TextArea::new(&mut tree, root, area_opts()));
    }
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    frame(&mut tree);
    for area in &areas {
        area.set_value(&mut tree, &largo());
    }
    quieta(&mut tree, root, POS, "diez respuestas");
}

// ------------------------------------------------------- pedidos explícitos

#[test]
fn e01_un_pedido_explicito_de_la_app_se_cumple_sin_foco() {
    let (mut tree, root) = pagina();
    relleno(&mut tree, root, 1200.0);
    let fila = tree.create_widget(Some(root), caja(None, 160.0), Paint::None);
    let area = TextArea::new(&mut tree, fila, area_opts());
    relleno(&mut tree, root, 1200.0);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    area.set_value(&mut tree, &largo());
    quieta(&mut tree, root, POS, "sin pedido");
    let opts = RevealOptions::default();
    assert!(tree.ensure_rect_visible(fila, [0.0, 0.0, 300.0, 160.0], opts));
    let pedida = y(&tree, root);
    assert!(pedida > POS && a_la_vista(&tree, area.widget()));
    quieta(&mut tree, root, pedida, "queda donde la app pidió");
}

#[test]
fn e02_mover_la_pagina_con_un_texto_pendiente_gana_el_usuario() {
    let (mut tree, root, area) = con_area();
    area.set_value(&mut tree, &largo());
    tree.set_scroll_offset(root, [0.0, 10.0]);
    quieta(&mut tree, root, 10.0, "scroll manual");
}

#[test]
fn e03_la_altura_que_crece_abajo_no_mueve_la_pagina() {
    let (mut tree, root, area) = con_area();
    area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    let antes = tree.scroll_max(root)[1];
    area.set_value(&mut tree, &largo());
    quieta(&mut tree, root, POS, "contenido más alto");
    assert!(tree.scroll_max(root)[1] > antes + 100.0);
}
