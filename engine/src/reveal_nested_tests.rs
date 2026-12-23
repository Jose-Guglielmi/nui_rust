//! P078 y P079: mostrar algo dentro de scrolls anidados y mostrar el editor que
//! recibe el foco con el layout pendiente.
//!
//! La visibilidad se mide en la ESCENA (rect emitido ∩ recorte ∩ ventana), no
//! con el valor que devuelve la función ni con la posición de los scrolls.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use crate::scene::{Scene, SceneSpan};
use crate::taffy::Overflow;
use crate::taffy::prelude::{Display, FlexDirection, Position, Rect, Size, Style, length};
use crate::text_area::{TextArea, TextAreaHeightMode, TextAreaOpts};
use crate::text_field::{TextField, TextFieldOpts};
use crate::tree::{Paint, RevealOptions, WidgetId, WidgetTree, content_box_at};

const VIEW: [f32; 2] = [400.0, 600.0];
const MARCA: [f32; 4] = [0.9, 0.1, 0.7, 1.0];
const V: FlexDirection = FlexDirection::Column;
const H: FlexDirection = FlexDirection::Row;

// ------------------------------------------------------------- construcción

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

fn caja(tree: &mut WidgetTree, padre: WidgetId, tam: [f32; 2]) -> WidgetId {
    tree.create_widget(Some(padre), estilo(V, tam), Paint::None)
}

fn objetivo(tree: &mut WidgetTree, padre: WidgetId, tam: [f32; 2]) -> WidgetId {
    tree.create_widget(Some(padre), estilo(V, tam), Paint::Solid { color: MARCA })
}

fn scroller(
    tree: &mut WidgetTree,
    padre: Option<WidgetId>,
    dir: FlexDirection,
    tam: [f32; 2],
) -> WidgetId {
    let id = tree.create_widget(padre, estilo(dir, tam), Paint::None);
    tree.set_scrollable(id, true);
    id
}

/// Relleno en el eje de `dir`.
fn hueco(tree: &mut WidgetTree, padre: WidgetId, dir: FlexDirection, largo: f32) -> WidgetId {
    let tam = if dir == V {
        [10.0, largo]
    } else {
        [largo, 10.0]
    };
    caja(tree, padre, tam)
}

fn pagina() -> (WidgetTree, WidgetId) {
    let mut tree = WidgetTree::new();
    let root = scroller(&mut tree, None, V, VIEW);
    (tree, root)
}

fn vista() -> Size<f32> {
    Size {
        width: VIEW[0],
        height: VIEW[1],
    }
}

/// Un frame de la app: layout si hace falta, fase post-layout y evitación.
fn frame(tree: &mut WidgetTree) {
    if tree.needs_layout(vista()) {
        let root = tree.root().expect("raíz");
        assert!(tree.compute_layout(root, vista()));
        let _ = tree.run_post_layout_hooks();
    }
    tree.run_ime_avoidance_post_layout_for_test(VIEW);
}

/// Corre frames hasta que no queda layout; exige que sean pocos.
fn asentar(tree: &mut WidgetTree) {
    for _ in 0..4 {
        frame(tree);
        if !tree.needs_layout(vista()) {
            return;
        }
    }
    panic!("el layout no se asienta");
}

fn y(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.scroll_offset(id)[1]
}

fn x(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.scroll_offset(id)[0]
}

fn todo(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
    let layout = tree.layout(id).expect("layout");
    [0.0, 0.0, layout.size.width, layout.size.height]
}

fn mostrar(tree: &mut WidgetTree, id: WidgetId) -> bool {
    let rect = todo(tree, id);
    tree.ensure_rect_visible(id, rect, RevealOptions::default())
}

fn cruzar(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let ini = [a[0].max(b[0]), a[1].max(b[1])];
    let fin = [
        (a[0] + a[2]).min(b[0] + b[2]),
        (a[1] + a[3]).min(b[1] + b[3]),
    ];
    [
        ini[0],
        ini[1],
        (fin[0] - ini[0]).max(0.0),
        (fin[1] - ini[1]).max(0.0),
    ]
}

/// Lo que se ve en la ventana del rect pintado con `MARCA`, según la escena.
fn pintado(tree: &mut WidgetTree) -> [f32; 4] {
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);
    let ventana = [0.0, 0.0, VIEW[0], VIEW[1]];
    for span in scene.spans() {
        if let SceneSpan::Rects { start, len, clip } = span {
            for rect in &scene.rects()[*start as usize..(*start + *len) as usize] {
                if rect.color == MARCA {
                    let caja = [
                        rect.position[0],
                        rect.position[1],
                        rect.size[0],
                        rect.size[1],
                    ];
                    let visto = cruzar(caja, ventana);
                    return clip.map_or(visto, |clip| cruzar(visto, clip));
                }
            }
        }
    }
    [0.0; 4]
}

fn exigir_entero(tree: &mut WidgetTree, id: WidgetId, que: &str) {
    let tam = todo(tree, id);
    let visto = pintado(tree);
    assert!(
        (visto[2] - tam[2]).abs() < 0.01 && (visto[3] - tam[3]).abs() < 0.01,
        "{que}: se ve {visto:?} de {tam:?}"
    );
}

/// Parte visible de un rect absoluto que vive DENTRO de `id`: lo recortan la
/// ventana y el content box de `id` y de cada scroll que lo contiene.
fn a_la_vista(tree: &WidgetTree, id: WidgetId, rect: [f32; 4]) -> [f32; 4] {
    let mut visto = cruzar(rect, [0.0, 0.0, VIEW[0], VIEW[1]]);
    let mut actual = Some(id);
    while let Some(nodo) = actual {
        if tree.scrollable(nodo) {
            let abs = tree.absolute_rect(nodo).expect("layout");
            let layout = tree.layout(nodo).expect("layout");
            visto = cruzar(visto, content_box_at([abs[0], abs[1]], layout));
        }
        actual = tree.parent(nodo);
    }
    visto
}

/// ¿Se ve entero el cursor del editor `id`?
fn cursor_visible(tree: &WidgetTree, id: WidgetId, tapa: f32) -> bool {
    let caret = tree.ime_caret_rect(id).expect("cursor");
    let visto = a_la_vista(tree, id, caret);
    caret[3] > 0.0
        && (visto[3] - caret[3]).abs() < 0.6
        && visto[2] > 0.0
        && caret[1] + caret[3] <= VIEW[1] - tapa + 0.6
}

fn exigir_cursor(tree: &WidgetTree, id: WidgetId, que: &str) {
    assert!(
        cursor_visible(tree, id, 0.0),
        "{que}: cursor {:?}, visible {:?}",
        tree.ime_caret_rect(id),
        tree.ime_caret_rect(id).map(|r| a_la_vista(tree, id, r))
    );
}

/// Página con 1200 px, un scroll de 300 con el objetivo a los 400, y 1200 px.
fn p078() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [300.0, 300.0]);
    hueco(&mut tree, dentro, V, 400.0);
    let hoja = objetivo(&mut tree, dentro, [120.0, 40.0]);
    hueco(&mut tree, dentro, V, 400.0);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    (tree, root, dentro, hoja)
}

fn campo_opts() -> TextFieldOpts {
    TextFieldOpts {
        width: 200.0,
        clipboard: None,
        ..TextFieldOpts::default()
    }
}

fn area_opts() -> TextAreaOpts {
    TextAreaOpts {
        width: 300.0,
        height: 120.0,
        clipboard: None,
        ..TextAreaOpts::default()
    }
}

/// Formulario: una caja que cambia de alto, 1200 px, el campo y 1200 px.
struct Formulario {
    tree: WidgetTree,
    root: WidgetId,
    aviso: WidgetId,
    campo: TextField,
}

const POS: f32 = 300.0;

fn formulario() -> Formulario {
    let (mut tree, root) = pagina();
    let aviso = caja(&mut tree, root, [300.0, 20.0]);
    hueco(&mut tree, root, V, 1180.0);
    let campo = TextField::new(&mut tree, root, campo_opts());
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    frame(&mut tree);
    assert_eq!(y(&tree, root), POS, "precondición");
    Formulario {
        tree,
        root,
        aviso,
        campo,
    }
}

impl Formulario {
    /// Cambia el alto del aviso: deja el layout pendiente.
    fn ensuciar(&mut self, alto: f32) {
        self.tree.set_style(self.aviso, estilo(V, [300.0, alto]));
        assert!(self.tree.needs_layout(vista()), "el layout queda pendiente");
    }

    fn enfocar(&mut self) {
        self.tree.set_focus(Some(self.campo.widget()));
        assert_eq!(self.tree.focused(), Some(self.campo.widget()));
    }

    fn exigir(&self, que: &str) {
        exigir_cursor(&self.tree, self.campo.widget(), que);
    }
}

fn tecla(c: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(c),
        text: Some(c),
        modifiers: KeyModifiers::default(),
    }
}

fn largo() -> String {
    (0..40).map(|n| format!("renglón {n}\n")).collect()
}

/// Corre frames sin cambios y exige que nada se mueva ni pida trabajo.
fn quieto(tree: &mut WidgetTree, scrolls: &[WidgetId], que: &str) {
    let antes: Vec<[f32; 2]> = scrolls.iter().map(|id| tree.scroll_offset(*id)).collect();
    let mut scene = Scene::new();
    tree.build_scene(&mut scene);
    let revision = tree.revision();
    for n in 0..4 {
        frame(tree);
        let ahora: Vec<[f32; 2]> = scrolls.iter().map(|id| tree.scroll_offset(*id)).collect();
        assert_eq!(ahora, antes, "{que}: frame {n}");
    }
    assert!(!tree.needs_layout(vista()), "{que}: layout en reposo");
    assert!(!tree.needs_scene(), "{que}: escena en reposo");
    assert_eq!(tree.revision(), revision, "{que}: árbol en reposo");
}

// ------------------------------------------------------- a: P078, geometría

#[test]
fn a01_p078_scroll_interior_fuera_de_la_vista() {
    let (mut tree, root, dentro, hoja) = p078();
    let movio = mostrar(&mut tree, hoja);
    eprintln!(
        "OBS P078: devuelve {movio}, interno {} de {}, página {} de {}, objetivo {:?}, se ve {:?}",
        y(&tree, dentro),
        tree.scroll_max(dentro)[1],
        y(&tree, root),
        tree.scroll_max(root)[1],
        tree.absolute_rect(hoja).unwrap(),
        pintado(&mut tree)
    );
    assert!(movio);
    exigir_entero(&mut tree, hoja, "P078");
    assert_eq!(
        [y(&tree, dentro), y(&tree, root)],
        [140.0, 900.0],
        "lo mínimo"
    );
}

#[test]
fn a02_visible_no_mueve_nada_ni_emite_eventos() {
    let (mut tree, root, dentro, hoja) = p078();
    tree.set_scroll_offset(root, [0.0, 1000.0]);
    tree.set_scroll_offset(dentro, [0.0, 200.0]);
    let eventos = Rc::new(Cell::new(0));
    for id in [root, dentro] {
        let eventos = Rc::clone(&eventos);
        tree.set_on_scroll(id, Box::new(move |_, _| eventos.set(eventos.get() + 1)));
    }
    exigir_entero(&mut tree, hoja, "ya se veía");
    assert!(!mostrar(&mut tree, hoja));
    assert_eq!([y(&tree, dentro), y(&tree, root)], [200.0, 1000.0]);
    assert_eq!(eventos.get(), 0);
}

#[test]
fn a03_parcialmente_visible_se_completa_con_lo_minimo() {
    let (mut tree, root, dentro, hoja) = p078();
    tree.set_scroll_offset(root, [0.0, 1000.0]);
    // Objetivo 400..440 del contenido; se ven 420..720: falta la mitad.
    tree.set_scroll_offset(dentro, [0.0, 420.0]);
    assert_eq!(pintado(&mut tree)[3], 20.0, "precondición");
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "parcial");
    assert_eq!([y(&tree, dentro), y(&tree, root)], [400.0, 1000.0]);
}

#[test]
fn a04_mas_alto_que_todo_alinea_el_inicio() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [300.0, 300.0]);
    hueco(&mut tree, dentro, V, 400.0);
    let hoja = objetivo(&mut tree, dentro, [120.0, 900.0]);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    assert!(mostrar(&mut tree, hoja));
    let visto = pintado(&mut tree);
    assert_eq!(visto[3], 300.0, "llena el scroll interior: {visto:?}");
    let abs = tree.absolute_rect(hoja).unwrap();
    assert_eq!(abs[1], visto[1], "se ve desde su inicio");
    let antes = [y(&tree, dentro), y(&tree, root)];
    assert!(!mostrar(&mut tree, hoja), "repetir no mueve");
    assert_eq!([y(&tree, dentro), y(&tree, root)], antes);
}

#[test]
fn a05_sin_tamano_o_invalido_no_mueve() {
    let (mut tree, root, dentro, hoja) = p078();
    for rect in [
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 10.0, 0.0],
        [0.0, 0.0, -5.0, 10.0],
        [f32::NAN, 0.0, 10.0, 10.0],
        [0.0, f32::INFINITY, 10.0, 10.0],
        [0.0, 0.0, 10.0, f32::NAN],
        [0.0, 0.0, f32::INFINITY, 10.0],
    ] {
        assert!(
            !tree.ensure_rect_visible(hoja, rect, RevealOptions::default()),
            "{rect:?}"
        );
        assert_eq!([y(&tree, dentro), y(&tree, root)], [0.0, 0.0], "{rect:?}");
    }
}

#[test]
fn a06_oculto_no_mueve() {
    for ocultar_padre in [false, true] {
        let (mut tree, root, dentro, hoja) = p078();
        let id = if ocultar_padre { dentro } else { hoja };
        let mut style = tree.style(id).clone();
        style.display = Display::None;
        tree.set_style(id, style);
        frame(&mut tree);
        assert!(!tree.ensure_rect_visible(
            hoja,
            [0.0, 900.0, 50.0, 40.0],
            RevealOptions::default()
        ));
        assert_eq!(y(&tree, root), 0.0);
        assert_eq!(y(&tree, dentro), 0.0);
    }
}

#[test]
fn a07_desmontado_no_mueve() {
    let (mut tree, root, dentro, hoja) = p078();
    let rect = todo(&tree, hoja);
    tree.remove(hoja);
    assert!(!tree.ensure_rect_visible(hoja, rect, RevealOptions::default()));
    assert_eq!([y(&tree, dentro), y(&tree, root)], [0.0, 0.0]);
}

#[test]
fn a08_contenedores_sin_scroll_intermedios() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1500.0);
    let a = caja(&mut tree, root, [300.0, 200.0]);
    let b = caja(&mut tree, a, [250.0, 150.0]);
    hueco(&mut tree, b, V, 90.0);
    let hoja = objetivo(&mut tree, b, [120.0, 40.0]);
    hueco(&mut tree, root, V, 1500.0);
    frame(&mut tree);
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "sin scroll en medio");
    assert_eq!(y(&tree, root), 1500.0 + 90.0 + 40.0 - VIEW[1]);
}

#[test]
fn a09_recorte_permanente_fuera_de_la_vista() {
    // `Hidden` no se desplaza: si el objetivo cabe en él, alcanza la página.
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let recorte = tree.create_widget(
        Some(root),
        Style {
            overflow: crate::taffy::Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..estilo(V, [300.0, 200.0])
        },
        Paint::None,
    );
    hueco(&mut tree, recorte, V, 100.0);
    let hoja = objetivo(&mut tree, recorte, [120.0, 40.0]);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "dentro del recorte");
    assert_eq!(y(&tree, root), 1200.0 + 140.0 - VIEW[1]);
    assert!(!mostrar(&mut tree, hoja));
}

#[test]
fn a10_inicio_y_final_del_contenido() {
    for (arriba, abajo, esperado) in [(0.0, 760.0, [0.0, 640.0]), (760.0, 0.0, [500.0, 900.0])] {
        let (mut tree, root) = pagina();
        hueco(&mut tree, root, V, 1200.0);
        let dentro = scroller(&mut tree, Some(root), V, [300.0, 300.0]);
        hueco(&mut tree, dentro, V, arriba);
        let hoja = objetivo(&mut tree, dentro, [120.0, 40.0]);
        hueco(&mut tree, dentro, V, abajo);
        hueco(&mut tree, root, V, 1200.0);
        frame(&mut tree);
        assert!(mostrar(&mut tree, hoja));
        exigir_entero(&mut tree, hoja, "extremo");
        assert_eq!([y(&tree, dentro), y(&tree, root)], esperado);
    }
}

#[test]
fn a11_fuera_de_lo_alcanzable_no_arrastra_la_pagina() {
    // El scroll interior no se desplaza en horizontal y el objetivo asoma por la
    // derecha: ese eje no tiene solución, el vertical sí.
    let (mut tree, root) = pagina();
    let ancho = caja(&mut tree, root, [1500.0, 1200.0]);
    let dentro = scroller(&mut tree, Some(ancho), V, [300.0, 300.0]);
    tree.set_scroll_policy(
        dentro,
        crate::tree::ScrollPolicy {
            horizontal: crate::tree::ScrollMode::Disabled,
            vertical: crate::tree::ScrollMode::Auto,
        },
    );
    hueco(&mut tree, dentro, V, 500.0);
    let fila = tree.create_widget(Some(dentro), estilo(H, [900.0, 40.0]), Paint::None);
    hueco(&mut tree, fila, H, 700.0);
    let hoja = objetivo(&mut tree, fila, [50.0, 40.0]);
    hueco(&mut tree, dentro, V, 500.0);
    frame(&mut tree);
    for _ in 0..3 {
        let _ = mostrar(&mut tree, hoja);
        assert_eq!(tree.scroll_offset(dentro), [0.0, 240.0], "su eje sí");
        assert_eq!(tree.scroll_offset(root), [0.0, 0.0], "sin arrastrar");
    }
}

#[test]
fn a12_margen_en_cada_nivel_y_sin_deriva() {
    let (mut tree, root, dentro, hoja) = p078();
    let rect = todo(&tree, hoja);
    let opts = RevealOptions { margin: 16.0 };
    assert!(tree.ensure_rect_visible(hoja, rect, opts));
    exigir_entero(&mut tree, hoja, "con margen");
    let visto = pintado(&mut tree);
    assert!(visto[1] + visto[3] <= VIEW[1] - 16.0 + 0.01, "{visto:?}");
    let antes = [y(&tree, dentro), y(&tree, root)];
    for _ in 0..5 {
        assert!(!tree.ensure_rect_visible(hoja, rect, opts), "sin deriva");
    }
    assert_eq!([y(&tree, dentro), y(&tree, root)], antes);
}

#[test]
fn a13_margen_al_final_del_contenido_no_deriva() {
    // El objetivo es lo último del scroll interior: no hay sitio para el margen.
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [300.0, 300.0]);
    hueco(&mut tree, dentro, V, 600.0);
    let hoja = objetivo(&mut tree, dentro, [120.0, 40.0]);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    let rect = todo(&tree, hoja);
    let opts = RevealOptions { margin: 16.0 };
    let _ = tree.ensure_rect_visible(hoja, rect, opts);
    exigir_entero(&mut tree, hoja, "final con margen");
    let antes = [y(&tree, dentro), y(&tree, root)];
    for _ in 0..5 {
        let _ = tree.ensure_rect_visible(hoja, rect, opts);
    }
    assert_eq!([y(&tree, dentro), y(&tree, root)], antes, "sin deriva");
}

#[test]
fn a14_margen_mayor_que_el_viewport_no_esconde_el_objetivo() {
    let (mut tree, _root, _dentro, hoja) = p078();
    let rect = todo(&tree, hoja);
    for margin in [140.0, 280.0, 500.0, 5000.0] {
        let _ = tree.ensure_rect_visible(hoja, rect, RevealOptions { margin });
        exigir_entero(&mut tree, hoja, "margen enorme");
    }
}

#[test]
fn a15_padding_y_bordes_en_los_dos_scrolls() {
    let (mut tree, root) = pagina();
    let con_marco = |tree: &mut WidgetTree, id: WidgetId, pad: f32, borde: f32| {
        let mut style = tree.style(id).clone();
        style.padding = Rect::length(pad);
        style.border = Rect::length(borde);
        tree.set_style(id, style);
    };
    con_marco(&mut tree, root, 24.0, 3.0);
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [300.0, 300.0]);
    con_marco(&mut tree, dentro, 12.0, 2.0);
    hueco(&mut tree, dentro, V, 400.0);
    let hoja = objetivo(&mut tree, dentro, [120.0, 40.0]);
    hueco(&mut tree, dentro, V, 400.0);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "con marco");
    let visto = pintado(&mut tree);
    assert_eq!(visto[1] + visto[3], VIEW[1] - 27.0, "contra el content box");
    assert!(!mostrar(&mut tree, hoja));
}

#[test]
fn a16_objetivo_bajo_position_fixed_no_mueve_la_pagina() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 2000.0);
    let mut style = estilo(V, [300.0, 200.0]);
    style.position = Position::Fixed;
    style.inset = Rect {
        left: length(20.0),
        top: length(100.0),
        right: crate::taffy::prelude::auto(),
        bottom: crate::taffy::prelude::auto(),
    };
    let panel = tree.create_widget(Some(root), style, Paint::None);
    let dentro = scroller(&mut tree, Some(panel), V, [300.0, 200.0]);
    hueco(&mut tree, dentro, V, 500.0);
    let hoja = objetivo(&mut tree, dentro, [120.0, 40.0]);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, 700.0]);
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "panel fijo");
    assert_eq!(y(&tree, dentro), 340.0);
    assert_eq!(y(&tree, root), 700.0, "la página de atrás no se toca");
}

// ------------------------------------------------------ b: scrolls anidados

struct Nivel {
    dir: FlexDirection,
    antes: f32,
    despues: f32,
}

/// Cadena de scrolls del más externo al más interno, con el objetivo dentro.
fn cadena(niveles: &[Nivel], hoja: [f32; 2]) -> (WidgetTree, Vec<WidgetId>, WidgetId) {
    let mut tree = WidgetTree::new();
    let mut ids: Vec<WidgetId> = Vec::new();
    let mut colas = Vec::new();
    for (n, nivel) in niveles.iter().enumerate() {
        let tam = [VIEW[0] - 12.0 * n as f32, VIEW[1] - 20.0 * n as f32];
        let padre = ids.last().copied();
        let id = scroller(&mut tree, padre, nivel.dir, tam);
        if let Some((padre, dir, largo)) = colas.pop() {
            hueco(&mut tree, padre, dir, largo);
        }
        hueco(&mut tree, id, nivel.dir, nivel.antes);
        colas.push((id, nivel.dir, nivel.despues));
        ids.push(id);
    }
    let interno = *ids.last().expect("niveles");
    let hoja = objetivo(&mut tree, interno, hoja);
    let (padre, dir, largo) = colas.pop().expect("cola");
    hueco(&mut tree, padre, dir, largo);
    frame(&mut tree);
    (tree, ids, hoja)
}

fn nivel(dir: FlexDirection, antes: f32, despues: f32) -> Nivel {
    Nivel {
        dir,
        antes,
        despues,
    }
}

/// Muestra el objetivo, exige verlo entero y que repetir no mueva nada.
fn comprobar_cadena(niveles: &[Nivel], inicio: Option<&[[f32; 2]]>, que: &str) -> Vec<[f32; 2]> {
    let (mut tree, ids, hoja) = cadena(niveles, [60.0, 30.0]);
    if let Some(inicio) = inicio {
        for (id, pos) in ids.iter().zip(inicio) {
            tree.set_scroll_offset(*id, *pos);
        }
    }
    let _ = mostrar(&mut tree, hoja);
    exigir_entero(&mut tree, hoja, que);
    let queda: Vec<[f32; 2]> = ids.iter().map(|id| tree.scroll_offset(*id)).collect();
    assert!(!mostrar(&mut tree, hoja), "{que}: repetir no mueve");
    let otra: Vec<[f32; 2]> = ids.iter().map(|id| tree.scroll_offset(*id)).collect();
    assert_eq!(queda, otra, "{que}");
    queda
}

#[test]
fn b01_vertical_en_vertical() {
    let pos = comprobar_cadena(
        &[nivel(V, 1500.0, 900.0), nivel(V, 1200.0, 900.0)],
        None,
        "VV",
    );
    assert_eq!(pos, [[0.0, 1480.0], [0.0, 650.0]]);
}

#[test]
fn b02_horizontal_en_horizontal() {
    let pos = comprobar_cadena(
        &[nivel(H, 1500.0, 900.0), nivel(H, 1200.0, 900.0)],
        None,
        "HH",
    );
    assert_eq!(pos, [[1488.0, 0.0], [872.0, 0.0]]);
}

#[test]
fn b03_vertical_en_horizontal() {
    let pos = comprobar_cadena(
        &[nivel(H, 1500.0, 900.0), nivel(V, 1200.0, 900.0)],
        None,
        "HV",
    );
    assert!(pos[0][0] > 0.0 && pos[0][1] == 0.0, "{pos:?}");
    assert!(pos[1][1] > 0.0 && pos[1][0] == 0.0, "{pos:?}");
}

#[test]
fn b04_horizontal_en_vertical() {
    let pos = comprobar_cadena(
        &[nivel(V, 1500.0, 900.0), nivel(H, 1200.0, 900.0)],
        None,
        "VH",
    );
    assert!(pos[0][1] > 0.0 && pos[0][0] == 0.0, "{pos:?}");
    assert!(pos[1][0] > 0.0 && pos[1][1] == 0.0, "{pos:?}");
}

#[test]
fn b05_dos_ejes_en_cada_scroll() {
    let (mut tree, root) = pagina();
    let lienzo = caja(&mut tree, root, [2000.0, 2000.0]);
    let fila = tree.create_widget(Some(lienzo), estilo(H, [2000.0, 400.0]), Paint::None);
    hueco(&mut tree, fila, H, 1100.0);
    let columna = caja(&mut tree, fila, [320.0, 900.0]);
    hueco(&mut tree, columna, V, 800.0);
    let dentro = scroller(&mut tree, Some(columna), V, [300.0, 200.0]);
    let grande = tree.create_widget(Some(dentro), estilo(H, [1500.0, 1500.0]), Paint::None);
    hueco(&mut tree, grande, H, 700.0);
    let col = caja(&mut tree, grande, [100.0, 1400.0]);
    hueco(&mut tree, col, V, 900.0);
    let hoja = objetivo(&mut tree, col, [80.0, 40.0]);
    frame(&mut tree);
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "dos ejes");
    for id in [root, dentro] {
        assert!(x(&tree, id) > 0.0 && y(&tree, id) > 0.0);
    }
    assert!(!mostrar(&mut tree, hoja));
}

fn alternados(n: usize, antes: f32) -> Vec<Nivel> {
    (0..n)
        .map(|k| {
            nivel(
                if k % 2 == 0 { V } else { H },
                antes + 50.0 * k as f32,
                900.0,
            )
        })
        .collect()
}

#[test]
fn b06_tres_niveles() {
    comprobar_cadena(
        &[
            nivel(V, 900.0, 900.0),
            nivel(V, 1100.0, 900.0),
            nivel(V, 1300.0, 900.0),
        ],
        None,
        "3 V",
    );
    comprobar_cadena(&alternados(3, 900.0), None, "3 alternados");
}

#[test]
fn b07_cinco_niveles() {
    let verticales: Vec<Nivel> = (0..5).map(|_| nivel(V, 1000.0, 800.0)).collect();
    let pos = comprobar_cadena(&verticales, None, "5 V");
    assert!(
        pos.iter().all(|p| p[1] > 0.0),
        "se mueven los cinco: {pos:?}"
    );
    comprobar_cadena(&alternados(5, 900.0), None, "5 alternados");
}

#[test]
fn b08_diez_niveles() {
    let verticales: Vec<Nivel> = (0..10).map(|_| nivel(V, 1000.0, 800.0)).collect();
    comprobar_cadena(&verticales, None, "10 V");
    comprobar_cadena(&alternados(10, 700.0), None, "10 alternados");
}

#[test]
fn b09_interior_parcialmente_visible() {
    let pos = comprobar_cadena(
        &[nivel(V, 400.0, 900.0), nivel(V, 700.0, 900.0)],
        None,
        "asoma",
    );
    // El interior (580 px) asoma 200; el objetivo queda pegado a su final.
    assert_eq!(pos, [[0.0, 380.0], [0.0, 150.0]]);
}

#[test]
fn b10_solo_desplazado_el_exterior() {
    // El exterior ya pasó de largo: hay que volver hacia atrás.
    let inicio = [[0.0, 2380.0], [0.0, 0.0]];
    let pos = comprobar_cadena(
        &[nivel(V, 1200.0, 1800.0), nivel(V, 700.0, 900.0)],
        Some(&inicio),
        "exterior pasado",
    );
    assert!(pos[0][1] < 2380.0 && pos[0][1] > 1200.0, "{pos:?}");
}

#[test]
fn b11_solo_desplazado_el_interior() {
    let inicio = [[0.0, 0.0], [0.0, 900.0]];
    let pos = comprobar_cadena(
        &[nivel(V, 1200.0, 900.0), nivel(V, 300.0, 900.0)],
        Some(&inicio),
        "interior pasado",
    );
    assert_eq!(pos[1][1], 300.0, "vuelve justo hasta el inicio");
    assert_eq!(pos[0][1], 1200.0 + 30.0 - VIEW[1]);
}

#[test]
fn b12_desplazados_los_dos() {
    for (fuera, dentro) in [
        (0.0, 0.0),
        (2000.0, 100.0),
        (2000.0, 1000.0),
        (600.0, 1000.0),
        (1300.0, 420.0),
    ] {
        let inicio = [[0.0, fuera], [0.0, dentro]];
        comprobar_cadena(
            &[nivel(V, 1200.0, 1800.0), nivel(V, 700.0, 900.0)],
            Some(&inicio),
            "ambos",
        );
    }
}

#[test]
fn b13_objetivo_al_comienzo_y_al_final_de_cada_nivel() {
    for antes in [0.0, 1000.0] {
        for dentro in [0.0, 1000.0] {
            comprobar_cadena(
                &[
                    nivel(V, antes, 1000.0 - antes),
                    nivel(V, dentro, 1000.0 - dentro),
                ],
                None,
                "extremos",
            );
        }
    }
}

#[test]
fn b14_filas_de_alto_variable() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 900.0);
    let lista = scroller(&mut tree, Some(root), V, [360.0, 260.0]);
    let filas: Vec<WidgetId> = (0..30)
        .map(|n| caja(&mut tree, lista, [340.0, 24.0 + 13.0 * (n % 7) as f32]))
        .collect();
    hueco(&mut tree, root, V, 900.0);
    frame(&mut tree);
    for fila in [29, 0, 17, 3, 22, 11] {
        tree.set_scroll_offset(root, [0.0, 0.0]);
        let id = filas[fila];
        tree.set_paint(id, Paint::Solid { color: MARCA });
        let _ = mostrar(&mut tree, id);
        exigir_entero(&mut tree, id, "fila");
        tree.set_paint(id, Paint::None);
    }
}

#[test]
fn b15_los_hermanos_no_se_mueven() {
    let (mut tree, root) = pagina();
    let mut listas = Vec::new();
    for _ in 0..4 {
        hueco(&mut tree, root, V, 700.0);
        let lista = scroller(&mut tree, Some(root), V, [300.0, 200.0]);
        hueco(&mut tree, lista, V, 600.0);
        listas.push((lista, caja(&mut tree, lista, [100.0, 40.0])));
        hueco(&mut tree, lista, V, 600.0);
    }
    frame(&mut tree);
    for (n, (lista, _)) in listas.iter().enumerate() {
        tree.set_scroll_offset(*lista, [0.0, 30.0 + n as f32]);
    }
    tree.set_paint(listas[2].1, Paint::Solid { color: MARCA });
    assert!(mostrar(&mut tree, listas[2].1));
    exigir_entero(&mut tree, listas[2].1, "la tercera");
    for n in [0, 1, 3] {
        assert_eq!(y(&tree, listas[n].0), 30.0 + n as f32, "hermana {n}");
    }
}

#[test]
fn b16_objetivo_absoluto_dentro_del_scroll_interior() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [300.0, 300.0]);
    let alto = caja(&mut tree, dentro, [280.0, 1200.0]);
    let mut style = estilo(V, [50.0, 40.0]);
    style.position = Position::Absolute;
    style.inset = Rect {
        left: length(30.0),
        top: length(800.0),
        right: crate::taffy::prelude::auto(),
        bottom: crate::taffy::prelude::auto(),
    };
    let hoja = tree.create_widget(Some(alto), style, Paint::Solid { color: MARCA });
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "absoluto");
}

#[test]
fn b17_el_interior_completa_lo_que_el_exterior_no_puede() {
    // El interior es más alto que la ventana y la página ya no baja más: lo que
    // falta solo lo puede dar el interior.
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 100.0);
    let dentro = scroller(&mut tree, Some(root), V, [300.0, 540.0]);
    hueco(&mut tree, dentro, V, 480.0);
    let hoja = objetivo(&mut tree, dentro, [120.0, 40.0]);
    hueco(&mut tree, dentro, V, 600.0);
    frame(&mut tree);
    // Queda un tope de 40 px para la página: baja y luego se vuelve arriba.
    tree.set_scroll_policy(
        root,
        crate::tree::ScrollPolicy {
            horizontal: crate::tree::ScrollMode::Auto,
            vertical: crate::tree::ScrollMode::Disabled,
        },
    );
    asentar(&mut tree);
    assert_eq!(tree.scroll_max(root)[1], 0.0, "la página no se desplaza");
    assert_eq!(pintado(&mut tree)[3], 20.0, "precondición: asoma la mitad");
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "lo da el interior");
    assert_eq!(y(&tree, dentro), 20.0, "lo mínimo");
    assert!(!mostrar(&mut tree, hoja));
}

#[test]
fn b18_callback_que_desmonta_el_objetivo_detiene_el_resto() {
    let (mut tree, root, dentro, hoja) = p078();
    tree.set_on_scroll(
        dentro,
        Box::new(move |tree, _| {
            if tree.contains(hoja) {
                tree.remove(hoja);
            }
        }),
    );
    assert!(mostrar(&mut tree, hoja), "el interior se movió");
    assert!(!tree.contains(hoja));
    assert_eq!(y(&tree, root), 0.0, "ya no hay nada que mostrar");
}

#[test]
fn b19_callback_que_desmonta_el_scroll_interior() {
    let (mut tree, root, dentro, hoja) = p078();
    tree.set_on_scroll(
        dentro,
        Box::new(move |tree, _| {
            if tree.contains(dentro) {
                tree.remove(dentro);
            }
        }),
    );
    let _ = mostrar(&mut tree, hoja);
    assert!(!tree.contains(dentro));
    assert_eq!(y(&tree, root), 0.0);
    asentar(&mut tree);
}

#[test]
fn b20_callback_que_vuelve_a_pedir_termina() {
    let (mut tree, root, dentro, hoja) = p078();
    let veces = Rc::new(Cell::new(0));
    for id in [root, dentro] {
        let veces = Rc::clone(&veces);
        tree.set_on_scroll(
            id,
            Box::new(move |tree, _| {
                veces.set(veces.get() + 1);
                assert!(veces.get() < 20, "recursión sin fin");
                let _ = mostrar(tree, hoja);
            }),
        );
    }
    assert!(mostrar(&mut tree, hoja));
    exigir_entero(&mut tree, hoja, "reentrante");
    assert_eq!([y(&tree, dentro), y(&tree, root)], [140.0, 900.0]);
}

// ------------------------------------------------- c: geometría generativa

/// Generador determinista (xorshift): mismas formas en cada corrida.
struct Azar(u64);

impl Azar {
    fn entre(&mut self, min: u32, max: u32) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (min + (self.0 % u64::from(max - min + 1)) as u32) as f32
    }
}

/// ¿Existe alguna posición de los scrolls que muestre entero el objetivo?
///
/// Oráculo independiente del motor: propaga el intervalo de desplazamientos
/// acumulados alcanzables desde dentro hacia la ventana.
fn alcanzable(tree: &WidgetTree, hoja: WidgetId, eje: usize) -> bool {
    let rect = tree.absolute_rect(hoja).unwrap();
    let (ini, largo) = (rect[eje], rect[eje + 2]);
    let (mut min, mut max) = (0.0_f32, 0.0_f32);
    let mut actual = tree.parent(hoja);
    while let Some(id) = actual {
        if tree.scrollable(id) {
            let abs = tree.absolute_rect(id).unwrap();
            let zona = content_box_at([abs[0], abs[1]], tree.layout(id).unwrap());
            min -= tree.scroll_offset(id)[eje];
            max += tree.scroll_max(id)[eje] - tree.scroll_offset(id)[eje];
            min = min.max(ini - zona[eje] - (zona[eje + 2] - largo));
            max = max.min(ini - zona[eje]);
            if min > max + 0.01 {
                return false;
            }
        }
        actual = tree.parent(id);
    }
    min.max(ini - (VIEW[eje] - largo)) <= max.min(ini) + 0.01
}

#[test]
fn c01_mil_formas_se_ve_si_y_solo_si_se_puede() {
    let mut azar = Azar(0x9E37_79B9_7F4A_7C15);
    let (mut posibles, mut imposibles) = (0, 0);
    for caso in 0..1000 {
        let mut tree = WidgetTree::new();
        let root = scroller(&mut tree, None, V, VIEW);
        let mut ids = vec![root];
        let niveles = azar.entre(1, 5) as usize;
        for _ in 1..niveles {
            let padre = *ids.last().unwrap();
            let fila = tree.create_widget(
                Some(padre),
                Style {
                    flex_direction: H,
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
            let (izq, arriba) = (azar.entre(0, 700), azar.entre(0, 900));
            hueco(&mut tree, fila, H, izq);
            let col = tree.create_widget(
                Some(fila),
                Style {
                    flex_direction: V,
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
            hueco(&mut tree, col, V, arriba);
            let tam = [azar.entre(60, 500), azar.entre(60, 700)];
            let id = scroller(&mut tree, Some(col), V, tam);
            let cola = azar.entre(0, 700);
            hueco(&mut tree, col, V, cola);
            let mut style = tree.style(id).clone();
            style.padding = Rect::length(azar.entre(0, 12));
            tree.set_style(id, style);
            ids.push(id);
        }
        let interno = *ids.last().unwrap();
        let fila = tree.create_widget(
            Some(interno),
            Style {
                flex_direction: H,
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let (izq, arriba) = (azar.entre(0, 700), azar.entre(0, 900));
        hueco(&mut tree, fila, H, izq);
        let col = tree.create_widget(
            Some(fila),
            Style {
                flex_direction: V,
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        hueco(&mut tree, col, V, arriba);
        let hoja = objetivo(&mut tree, col, [azar.entre(4, 90), azar.entre(4, 90)]);
        let cola = azar.entre(0, 500);
        hueco(&mut tree, col, V, cola);
        frame(&mut tree);
        for id in &ids {
            let max = tree.scroll_max(*id);
            let pos = [
                (azar.entre(0, 100) / 100.0 * max[0]).round(),
                (azar.entre(0, 100) / 100.0 * max[1]).round(),
            ];
            tree.set_scroll_offset(*id, pos);
        }
        let antes: Vec<[f32; 2]> = ids.iter().map(|id| tree.scroll_offset(*id)).collect();
        let tam = todo(&tree, hoja);
        let visto = pintado(&mut tree);
        let ya = (visto[2] - tam[2]).abs() < 0.01 && (visto[3] - tam[3]).abs() < 0.01;
        let posible = alcanzable(&tree, hoja, 0) && alcanzable(&tree, hoja, 1);
        let movio = mostrar(&mut tree, hoja);
        let queda: Vec<[f32; 2]> = ids.iter().map(|id| tree.scroll_offset(*id)).collect();
        assert_eq!(movio, queda != antes, "caso {caso}: devuelve si se movió");
        assert!(!ya || !movio, "caso {caso}: ya se veía y se movió");
        if posible {
            posibles += 1;
            exigir_entero(&mut tree, hoja, &format!("caso {caso}, {niveles} niveles"));
        } else {
            imposibles += 1;
        }
        assert!(!mostrar(&mut tree, hoja), "caso {caso}: repetir no mueve");
    }
    eprintln!("OBS generativa: {posibles} posibles, {imposibles} imposibles");
    assert!(posibles > 300 && imposibles > 20, "{posibles}/{imposibles}");
}

#[test]
fn c02_cadenas_verticales_con_margen() {
    let mut azar = Azar(77);
    for caso in 0..400 {
        let niveles: Vec<Nivel> = (0..azar.entre(1, 6) as usize)
            .map(|_| nivel(V, azar.entre(0, 1500), azar.entre(0, 1500)))
            .collect();
        let (mut tree, ids, hoja) = cadena(&niveles, [40.0, 30.0]);
        for id in &ids {
            let max = tree.scroll_max(*id)[1];
            tree.set_scroll_offset(*id, [0.0, (azar.entre(0, 100) / 100.0 * max).round()]);
        }
        let posible = alcanzable(&tree, hoja, 1);
        let rect = todo(&tree, hoja);
        let opts = RevealOptions {
            margin: azar.entre(0, 60),
        };
        let _ = tree.ensure_rect_visible(hoja, rect, opts);
        if posible {
            exigir_entero(&mut tree, hoja, &format!("caso {caso}"));
        }
        let queda: Vec<[f32; 2]> = ids.iter().map(|id| tree.scroll_offset(*id)).collect();
        for _ in 0..3 {
            let _ = tree.ensure_rect_visible(hoja, rect, opts);
        }
        let otra: Vec<[f32; 2]> = ids.iter().map(|id| tree.scroll_offset(*id)).collect();
        assert_eq!(queda, otra, "caso {caso}: sin deriva");
    }
}

// ------------------------------------- d: P079, TextField y layout pendiente

#[test]
fn d01_p079_foco_con_layout_pendiente() {
    let mut limpio = formulario();
    limpio.enfocar();
    frame(&mut limpio.tree);
    let mut sucio = formulario();
    sucio.ensuciar(80.0);
    sucio.enfocar();
    let durante = y(&sucio.tree, sucio.root);
    frame(&mut sucio.tree);
    eprintln!(
        "OBS P079: limpio 300 -> {}, pendiente 300 -> {} -> {}, cursor {:?}",
        y(&limpio.tree, limpio.root),
        durante,
        y(&sucio.tree, sucio.root),
        sucio.tree.ime_caret_rect(sucio.campo.widget())
    );
    limpio.exigir("layout limpio");
    sucio.exigir("layout pendiente");
    assert_eq!(durante, POS, "no se mueve con geometría vieja");
    assert_eq!(
        y(&sucio.tree, sucio.root),
        y(&limpio.tree, limpio.root) + 60.0,
        "lo mismo que con el layout limpio, 60 px más abajo"
    );
}

#[test]
fn d02_vacio_con_texto_y_con_seleccion() {
    for caso in ["vacío", "texto", "selección", "selección inversa", "todo"] {
        let mut f = formulario();
        if caso != "vacío" {
            f.campo.set_value(&mut f.tree, "ana@ejemplo");
            frame(&mut f.tree);
        }
        match caso {
            "selección" => f.campo.set_selection(&mut f.tree, 2, 7),
            "selección inversa" => f.campo.set_selection(&mut f.tree, 7, 2),
            "todo" => f.campo.set_selection(&mut f.tree, 0, 11),
            _ => {}
        }
        frame(&mut f.tree);
        assert_eq!(y(&f.tree, f.root), POS, "{caso}: sin foco no se mueve");
        f.ensuciar(80.0);
        f.enfocar();
        frame(&mut f.tree);
        f.exigir(caso);
        quieto(&mut f.tree, &[f.root], caso);
    }
}

#[test]
fn d03_texto_largo_muestra_tambien_el_cursor_en_horizontal() {
    for cursor in [0, 60, 119] {
        let mut f = formulario();
        let texto = "palabra ".repeat(15);
        f.campo.set_value(&mut f.tree, texto.trim_end());
        f.campo.set_selection(&mut f.tree, cursor, cursor);
        frame(&mut f.tree);
        f.ensuciar(80.0);
        f.enfocar();
        frame(&mut f.tree);
        f.exigir(&format!("cursor {cursor}"));
    }
}

#[test]
fn d04_campo_montado_en_el_mismo_frame() {
    let mut f = formulario();
    let nuevo = TextField::new(&mut f.tree, f.root, campo_opts());
    f.tree.set_focus(Some(nuevo.widget()));
    frame(&mut f.tree);
    exigir_cursor(&f.tree, nuevo.widget(), "recién montado");
}

#[test]
fn d05_seccion_desplegada_en_el_mismo_frame() {
    let mut f = formulario();
    let seccion = caja(&mut f.tree, f.root, [300.0, 200.0]);
    let campo = TextField::new(&mut f.tree, seccion, campo_opts());
    let visible = f.tree.style(seccion).clone();
    let mut oculta = visible.clone();
    oculta.display = Display::None;
    f.tree.set_style(seccion, oculta);
    frame(&mut f.tree);
    f.tree.set_focus(Some(campo.widget()));
    assert_eq!(f.tree.focused(), None, "oculto no recibe el foco");
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), POS, "ni mueve la página");
    f.tree.set_style(seccion, visible);
    f.tree.set_focus(Some(campo.widget()));
    frame(&mut f.tree);
    exigir_cursor(&f.tree, campo.widget(), "desplegada");
}

#[test]
fn d06_campo_en_scroll_anidado_fuera_de_la_vista() {
    for pendiente in [false, true] {
        let (mut tree, root) = pagina();
        let aviso = caja(&mut tree, root, [300.0, 20.0]);
        hueco(&mut tree, root, V, 1200.0);
        let dentro = scroller(&mut tree, Some(root), V, [320.0, 200.0]);
        hueco(&mut tree, dentro, V, 500.0);
        let campo = TextField::new(&mut tree, dentro, campo_opts());
        hueco(&mut tree, dentro, V, 500.0);
        hueco(&mut tree, root, V, 1200.0);
        frame(&mut tree);
        if pendiente {
            tree.set_style(aviso, estilo(V, [300.0, 90.0]));
        }
        tree.set_focus(Some(campo.widget()));
        frame(&mut tree);
        exigir_cursor(&tree, campo.widget(), "anidado");
        quieto(&mut tree, &[root, dentro], "anidado");
    }
}

#[test]
fn d07_la_solicitud_se_consume_y_el_motor_reposa() {
    let mut f = formulario();
    let base = f.tree.run_post_layout_hooks();
    f.ensuciar(80.0);
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("consumida");
    assert_eq!(f.tree.run_post_layout_hooks(), base, "no quedan listeners");
    quieto(&mut f.tree, &[f.root], "tras el foco");
    // Layouts posteriores ajenos: la solicitud no revive.
    f.tree.set_scroll_offset(f.root, [0.0, 0.0]);
    for alto in [30.0, 120.0, 20.0] {
        f.ensuciar(alto);
        frame(&mut f.tree);
        assert_eq!(y(&f.tree, f.root), 0.0, "alto {alto}");
    }
}

#[test]
fn d08_el_propio_campo_ensucia_el_layout_al_enfocarse() {
    // Texto puesto en el estado sin sincronizar: el foco lo pinta y remide.
    let mut f = formulario();
    f.campo
        .state()
        .borrow_mut()
        .insert_str("texto cargado por fuera del campo y bastante largo");
    assert!(!f.tree.needs_layout(vista()));
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("remedido");
}

#[test]
fn d09_valor_y_foco_en_el_mismo_frame() {
    let mut f = formulario();
    f.campo.set_value(&mut f.tree, "correo-invalido");
    f.ensuciar(60.0);
    f.enfocar();
    f.campo.set_value(&mut f.tree, "otro-correo-invalido");
    frame(&mut f.tree);
    f.exigir("valor y foco");
}

#[test]
fn d10_la_altura_cambia_despues_de_pedir_el_foco() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    f.ensuciar(400.0);
    f.ensuciar(260.0);
    frame(&mut f.tree);
    f.exigir("con la geometría final");
    assert!(y(&f.tree, f.root) > POS + 240.0);
}

#[test]
fn d11_foco_antes_del_primer_layout() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let campo = TextField::new(&mut tree, root, campo_opts());
    hueco(&mut tree, root, V, 1200.0);
    tree.set_focus(Some(campo.widget()));
    frame(&mut tree);
    exigir_cursor(&tree, campo.widget(), "primer frame");
}

#[test]
fn d12_pedir_de_nuevo_el_foco_que_ya_tiene_lo_muestra() {
    for pendiente in [false, true] {
        let mut f = formulario();
        f.enfocar();
        frame(&mut f.tree);
        f.tree.note_user_interaction();
        f.tree.set_scroll_offset(f.root, [0.0, 2000.0]);
        frame(&mut f.tree);
        assert!(!cursor_visible(&f.tree, f.campo.widget(), 0.0));
        let focos = Rc::new(Cell::new(0));
        let cuenta = Rc::clone(&focos);
        f.tree.set_on_focus(
            f.campo.widget(),
            Box::new(move |_, _| cuenta.set(cuenta.get() + 1)),
        );
        if pendiente {
            f.ensuciar(80.0);
        }
        f.enfocar();
        frame(&mut f.tree);
        f.exigir("foco repetido");
        assert_eq!(focos.get(), 0, "no hubo cambio de foco que avisar");
        quieto(&mut f.tree, &[f.root], "foco repetido");
    }
}

#[test]
fn d13_escribir_enseguida_funciona_y_sigue_a_la_vista() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    for c in "ana@x.com".chars() {
        assert!(f.tree.invoke_on_key(f.campo.widget(), &tecla(c)));
    }
    frame(&mut f.tree);
    assert_eq!(f.campo.text(), "ana@x.com");
    f.exigir("tras escribir");
}

// ------------------------------------------------------------- e: TextArea

fn con_area(modo: TextAreaHeightMode, texto: &str) -> (WidgetTree, WidgetId, WidgetId, TextArea) {
    let (mut tree, root) = pagina();
    let aviso = caja(&mut tree, root, [300.0, 20.0]);
    hueco(&mut tree, root, V, 1180.0);
    let area = TextArea::new(&mut tree, root, area_opts());
    area.set_height_mode(&mut tree, modo);
    area.set_value(&mut tree, texto);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    tree.set_scroll_offset(root, [0.0, POS]);
    frame(&mut tree);
    assert_eq!(y(&tree, root), POS, "precondición");
    (tree, root, aviso, area)
}

#[test]
fn e01_area_con_layout_pendiente() {
    for texto in ["", "corto", &largo()] {
        let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, texto);
        tree.set_style(aviso, estilo(V, [300.0, 80.0]));
        tree.set_focus(Some(area.widget()));
        frame(&mut tree);
        exigir_cursor(&tree, area.widget(), "área");
        quieto(&mut tree, &[root, area.widget()], "área");
    }
}

#[test]
fn e02_area_de_alto_por_contenido() {
    let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Content, &largo());
    tree.set_style(aviso, estilo(V, [300.0, 80.0]));
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    exigir_cursor(&tree, area.widget(), "por contenido");
    quieto(&mut tree, &[root], "por contenido");
}

#[test]
fn e03_area_en_scroll_anidado() {
    for pendiente in [false, true] {
        let (mut tree, root) = pagina();
        let aviso = caja(&mut tree, root, [300.0, 20.0]);
        hueco(&mut tree, root, V, 1200.0);
        let dentro = scroller(&mut tree, Some(root), V, [340.0, 200.0]);
        hueco(&mut tree, dentro, V, 500.0);
        let area = TextArea::new(&mut tree, dentro, area_opts());
        area.set_value(&mut tree, &largo());
        hueco(&mut tree, dentro, V, 500.0);
        hueco(&mut tree, root, V, 1200.0);
        frame(&mut tree);
        if pendiente {
            tree.set_style(aviso, estilo(V, [300.0, 90.0]));
        }
        tree.set_focus(Some(area.widget()));
        frame(&mut tree);
        exigir_cursor(&tree, area.widget(), "área anidada");
        quieto(&mut tree, &[root, dentro, area.widget()], "área anidada");
    }
}

#[test]
fn e04_area_pedir_de_nuevo_el_foco() {
    for pendiente in [false, true] {
        let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, &largo());
        tree.set_focus(Some(area.widget()));
        frame(&mut tree);
        tree.note_user_interaction();
        tree.set_scroll_offset(root, [0.0, 0.0]);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        frame(&mut tree);
        if pendiente {
            tree.set_style(aviso, estilo(V, [300.0, 80.0]));
        }
        tree.set_focus(Some(area.widget()));
        frame(&mut tree);
        exigir_cursor(&tree, area.widget(), "área, foco repetido");
    }
}

#[test]
fn e05_area_con_seleccion_y_texto_puesto_en_el_mismo_frame() {
    let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, "uno");
    tree.set_style(aviso, estilo(V, [300.0, 80.0]));
    area.set_value(&mut tree, &largo());
    area.set_selection(&mut tree, 5, 200);
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    exigir_cursor(&tree, area.widget(), "selección");
    quieto(&mut tree, &[root], "selección");
}

// ------------------------------------------------ f: cancelar y desmontar

/// Dos campos separados: a los 1200 px y a los 2400 px.
fn dos_campos() -> (Formulario, TextField) {
    let mut f = formulario();
    let otro = TextField::new(&mut f.tree, f.root, campo_opts());
    hueco(&mut f.tree, f.root, V, 1200.0);
    frame(&mut f.tree);
    (f, otro)
}

#[test]
fn f01_perder_el_foco_antes_del_layout_cancela() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    f.tree.set_focus(None);
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), POS);
    quieto(&mut f.tree, &[f.root], "sin foco");
}

#[test]
fn f02_dos_campos_antes_del_layout_gana_el_ultimo() {
    for orden in [[0, 1], [1, 0]] {
        let (mut f, otro) = dos_campos();
        let ids = [f.campo.widget(), otro.widget()];
        f.ensuciar(80.0);
        let movimientos = Rc::new(RefCell::new(Vec::new()));
        let anota = Rc::clone(&movimientos);
        f.tree.set_on_scroll(
            f.root,
            Box::new(move |_, pos| anota.borrow_mut().push(pos[1])),
        );
        for n in orden {
            f.tree.set_focus(Some(ids[n]));
        }
        frame(&mut f.tree);
        exigir_cursor(&f.tree, ids[orden[1]], "el último");
        assert!(!cursor_visible(&f.tree, ids[orden[0]], 0.0));
        assert_eq!(movimientos.borrow().len(), 1, "un solo desplazamiento");
        quieto(&mut f.tree, &[f.root], "tras el último");
    }
}

#[test]
fn f03_ida_y_vuelta_entre_campos() {
    let (mut f, otro) = dos_campos();
    f.ensuciar(80.0);
    f.enfocar();
    f.tree.set_focus(Some(otro.widget()));
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("vuelve al primero");
}

#[test]
fn f04_desmontado_antes_del_layout() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    f.tree.remove(f.campo.widget());
    frame(&mut f.tree);
    assert_eq!(f.tree.focused(), None);
    assert_eq!(y(&f.tree, f.root), POS);
    quieto(&mut f.tree, &[f.root], "desmontado");
}

#[test]
fn f05_oculto_antes_del_layout() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    let id = f.campo.widget();
    let visible = f.tree.style(id).clone();
    let mut oculto = visible.clone();
    oculto.display = Display::None;
    f.tree.set_style(id, oculto);
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), POS);
    // Reaparece sin foco: la solicitud vieja no revive.
    f.tree.set_style(id, visible);
    asentar(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), POS);
    quieto(&mut f.tree, &[f.root], "reaparece");
}

#[test]
fn f06_descolgado_antes_del_layout() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    let hijos: Vec<WidgetId> = f
        .tree
        .children(f.root)
        .iter()
        .copied()
        .filter(|id| *id != f.campo.widget())
        .collect();
    f.tree.set_children(f.root, &hijos);
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), POS);
}

#[test]
fn f07_un_callback_de_scroll_desmonta_el_campo() {
    let mut f = formulario();
    let id = f.campo.widget();
    f.tree.set_on_scroll(
        f.root,
        Box::new(move |tree, _| {
            if tree.contains(id) {
                tree.remove(id);
            }
        }),
    );
    f.ensuciar(80.0);
    f.enfocar();
    frame(&mut f.tree);
    asentar(&mut f.tree);
    assert!(!f.tree.contains(id));
    assert_eq!(f.tree.focused(), None);
    quieto(&mut f.tree, &[f.root], "desmontado por el callback");
}

#[test]
fn f08_otra_pagina_tapa_el_formulario() {
    // Navegar: la página vieja se oculta y otra recibe el foco.
    let mut tree = WidgetTree::new();
    let raiz = tree.create_widget(None, estilo(V, VIEW), Paint::None);
    let vieja = scroller(&mut tree, Some(raiz), V, VIEW);
    hueco(&mut tree, vieja, V, 1200.0);
    let campo = TextField::new(&mut tree, vieja, campo_opts());
    hueco(&mut tree, vieja, V, 1200.0);
    let nueva = scroller(&mut tree, Some(raiz), V, VIEW);
    let aviso = caja(&mut tree, nueva, [300.0, 20.0]);
    hueco(&mut tree, nueva, V, 2400.0);
    let mostrar_pagina = |tree: &mut WidgetTree, id: WidgetId, si: bool| {
        let mut style = tree.style(id).clone();
        style.display = if si { Display::Flex } else { Display::None };
        tree.set_style(id, style);
    };
    mostrar_pagina(&mut tree, nueva, false);
    frame(&mut tree);
    tree.set_scroll_offset(vieja, [0.0, 77.0]);
    tree.set_style(aviso, estilo(V, [300.0, 60.0]));
    tree.set_focus(Some(campo.widget()));
    mostrar_pagina(&mut tree, vieja, false);
    mostrar_pagina(&mut tree, nueva, true);
    asentar(&mut tree);
    // Un scroll oculto no tiene layout y el motor lo acota a 0 (`ui` guarda su
    // posición aparte): lo que importa es que la nueva no se mueva y que la
    // vieja no aparezca desplazada hasta el campo.
    assert_eq!([y(&tree, vieja), y(&tree, nueva)], [0.0, 0.0]);
    mostrar_pagina(&mut tree, nueva, false);
    mostrar_pagina(&mut tree, vieja, true);
    asentar(&mut tree);
    assert_eq!(y(&tree, vieja), 0.0);
}

// ----------------------------------------------- g: prioridad y scroll manual

#[test]
fn g01_scroll_manual_antes_del_layout_gana() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    f.tree.note_user_interaction();
    f.tree.set_scroll_offset(f.root, [0.0, 120.0]);
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), 120.0, "manda el usuario");
    quieto(&mut f.tree, &[f.root], "manual");
}

#[test]
fn g02_scroll_manual_despues_se_respeta() {
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("primero se muestra");
    f.tree.note_user_interaction();
    f.tree.set_scroll_offset(f.root, [0.0, 40.0]);
    for alto in [90.0, 300.0, 20.0] {
        f.ensuciar(alto);
        frame(&mut f.tree);
        assert_eq!(y(&f.tree, f.root), 40.0, "respuesta de alto {alto}");
    }
    // Escribir sí vuelve a mostrar el cursor.
    assert!(f.tree.invoke_on_key(f.campo.widget(), &tecla('a')));
    frame(&mut f.tree);
    f.exigir("al escribir");
}

#[test]
fn g03_el_orden_decide_igual_con_layout_limpio_o_pendiente() {
    let mut finales = Vec::new();
    for pendiente in [false, true] {
        let mut serie = Vec::new();
        for orden in ["foco,scroll", "scroll,foco", "foco,mostrar", "mostrar,foco"] {
            let mut f = formulario();
            let otra = caja(&mut f.tree, f.root, [100.0, 40.0]);
            frame(&mut f.tree);
            // Mismo alto final en los dos casos.
            f.tree.set_style(f.aviso, estilo(V, [300.0, 80.0]));
            if !pendiente {
                frame(&mut f.tree);
            }
            for paso in orden.split(',') {
                match paso {
                    "foco" => f.enfocar(),
                    "scroll" => {
                        let _ = f.tree.scroll_to(f.root, 0.0, 100.0);
                    }
                    _ => {
                        let _ = f.tree.ensure_rect_visible(
                            otra,
                            [0.0, 0.0, 100.0, 40.0],
                            RevealOptions::default(),
                        );
                    }
                }
            }
            frame(&mut f.tree);
            serie.push((orden, cursor_visible(&f.tree, f.campo.widget(), 0.0)));
            if orden == "foco,scroll" {
                assert_eq!(y(&f.tree, f.root), 100.0, "pendiente: {pendiente}");
            }
        }
        finales.push(serie);
    }
    assert_eq!(finales[0], finales[1]);
    assert_eq!(
        finales[0],
        [
            ("foco,scroll", false),
            ("scroll,foco", true),
            ("foco,mostrar", false),
            ("mostrar,foco", true),
        ]
    );
}

#[test]
fn g04_mover_otro_scroll_no_cancela() {
    let mut f = formulario();
    let lateral = scroller(&mut f.tree, Some(f.root), V, [300.0, 100.0]);
    hueco(&mut f.tree, lateral, V, 900.0);
    frame(&mut f.tree);
    f.ensuciar(80.0);
    f.enfocar();
    f.tree.set_scroll_offset(lateral, [0.0, 60.0]);
    frame(&mut f.tree);
    f.exigir("con otro scroll en marcha");
    assert_eq!(y(&f.tree, lateral), 60.0);
}

#[test]
fn g05_foco_restaurado_no_mueve_la_pagina() {
    let mut f = formulario();
    f.ensuciar(80.0);
    assert!(f.tree.restore_focus(f.campo.widget(), false));
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), POS);
    // Un pedido explícito posterior de la app sí lo muestra.
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("pedido de la app tras restaurar");
}

#[test]
fn g06_pulsar_no_cancela_la_solicitud() {
    // El toque que pulsa Guardar cuenta como interacción, pero no mueve nada.
    let mut f = formulario();
    f.ensuciar(80.0);
    f.enfocar();
    f.tree.note_user_interaction();
    frame(&mut f.tree);
    f.exigir("tras un toque");
}

#[test]
fn g07_el_ajuste_automatico_del_contenido_no_cancela() {
    // El contenido se acorta y el motor acota la página: no es un gesto.
    let mut f = formulario();
    let relleno = caja(&mut f.tree, f.root, [100.0, 3000.0]);
    frame(&mut f.tree);
    f.tree.set_scroll_offset(f.root, [0.0, 5000.0]);
    frame(&mut f.tree);
    f.tree.set_style(relleno, estilo(V, [100.0, 0.0]));
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("contenido acortado");
}

#[test]
fn g08_scroll_manual_con_un_area_pendiente() {
    let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, "texto");
    tree.set_style(aviso, estilo(V, [300.0, 80.0]));
    tree.set_focus(Some(area.widget()));
    tree.note_user_interaction();
    tree.set_scroll_offset(root, [0.0, 120.0]);
    frame(&mut tree);
    assert_eq!(y(&tree, root), 120.0, "manda el usuario");
}

// -------------------------------------------------- h: teclado de Android

const TECLADO: f32 = 260.0;

/// Página, scroll interior fuera de la vista y un campo dentro.
fn anidado(alto: f32) -> (WidgetTree, WidgetId, WidgetId, WidgetId, TextField) {
    let (mut tree, root) = pagina();
    let mut style = tree.style(root).clone();
    style.size = Size {
        width: crate::taffy::prelude::percent(1.0),
        height: crate::taffy::prelude::percent(1.0),
    };
    tree.set_style(root, style);
    let aviso = caja(&mut tree, root, [300.0, 20.0]);
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [320.0, alto]);
    hueco(&mut tree, dentro, V, 500.0);
    let campo = TextField::new(&mut tree, dentro, campo_opts());
    hueco(&mut tree, dentro, V, 500.0);
    hueco(&mut tree, root, V, 1200.0);
    frame(&mut tree);
    (tree, root, dentro, aviso, campo)
}

fn exigir_sobre_teclado(tree: &WidgetTree, id: WidgetId, que: &str) {
    assert!(
        cursor_visible(tree, id, TECLADO),
        "{que}: cursor {:?}",
        tree.ime_caret_rect(id)
    );
}

#[test]
fn h01_foco_con_el_teclado_abierto_en_scroll_anidado() {
    for alto in [200.0, 500.0] {
        for pendiente in [false, true] {
            let (mut tree, root, dentro, aviso, campo) = anidado(alto);
            tree.set_ime_keyboard_inset(TECLADO);
            asentar(&mut tree);
            if pendiente {
                tree.set_style(aviso, estilo(V, [300.0, 90.0]));
            }
            tree.set_focus(Some(campo.widget()));
            asentar(&mut tree);
            exigir_sobre_teclado(&tree, campo.widget(), "teclado abierto");
            quieto(&mut tree, &[root, dentro], "teclado abierto");
        }
    }
}

#[test]
fn h02_el_teclado_se_abre_mientras_el_layout_esta_pendiente() {
    let (mut tree, root, dentro, aviso, campo) = anidado(200.0);
    tree.set_style(aviso, estilo(V, [300.0, 90.0]));
    tree.set_focus(Some(campo.widget()));
    tree.set_ime_keyboard_inset(TECLADO);
    asentar(&mut tree);
    exigir_sobre_teclado(&tree, campo.widget(), "se abre a la vez");
    quieto(&mut tree, &[root, dentro], "se abre a la vez");
}

#[test]
fn h03_el_teclado_se_abre_despues() {
    let (mut tree, root, dentro, aviso, campo) = anidado(500.0);
    tree.set_style(aviso, estilo(V, [300.0, 90.0]));
    tree.set_focus(Some(campo.widget()));
    frame(&mut tree);
    exigir_cursor(&tree, campo.widget(), "sin teclado");
    for inset in [80.0, 180.0, TECLADO] {
        tree.set_ime_keyboard_inset(inset);
        asentar(&mut tree);
    }
    exigir_sobre_teclado(&tree, campo.widget(), "animación del teclado");
    let antes = [y(&tree, root), y(&tree, dentro)];
    tree.set_ime_keyboard_inset(0.0);
    asentar(&mut tree);
    exigir_cursor(&tree, campo.widget(), "al cerrarse");
    assert_eq!(y(&tree, dentro), antes[1], "cerrarlo no desplaza de más");
    quieto(&mut tree, &[root, dentro], "cerrado");
}

#[test]
fn h04_el_usuario_desplaza_con_el_teclado_abierto() {
    let (mut tree, root, dentro, _aviso, campo) = anidado(200.0);
    tree.set_focus(Some(campo.widget()));
    tree.set_ime_keyboard_inset(TECLADO);
    asentar(&mut tree);
    exigir_sobre_teclado(&tree, campo.widget(), "precondición");
    for (id, pos) in [
        (root, 400.0),
        (dentro, 100.0),
        (root, 2000.0),
        (dentro, 900.0),
    ] {
        tree.note_user_interaction();
        let queda = tree.set_scroll_offset(id, [0.0, pos]);
        for _ in 0..3 {
            frame(&mut tree);
        }
        assert_eq!(tree.scroll_offset(id), queda, "manda el usuario");
    }
    // Escribir sí trae de vuelta el cursor.
    assert!(tree.invoke_on_key(campo.widget(), &tecla('a')));
    asentar(&mut tree);
    exigir_sobre_teclado(&tree, campo.widget(), "al escribir");
}

#[test]
fn h05_foco_repetido_con_el_teclado_abierto() {
    let (mut tree, root, dentro, _aviso, campo) = anidado(200.0);
    tree.set_focus(Some(campo.widget()));
    tree.set_ime_keyboard_inset(TECLADO);
    asentar(&mut tree);
    tree.note_user_interaction();
    tree.set_scroll_offset(root, [0.0, 0.0]);
    tree.set_scroll_offset(dentro, [0.0, 0.0]);
    asentar(&mut tree);
    tree.set_focus(Some(campo.widget()));
    asentar(&mut tree);
    exigir_sobre_teclado(&tree, campo.widget(), "foco repetido");
}

#[test]
fn h06_campo_en_scroll_horizontal_con_teclado() {
    for teclado in [0.0, TECLADO] {
        for pendiente in [false, true] {
            let (mut tree, root) = pagina();
            let aviso = caja(&mut tree, root, [300.0, 20.0]);
            hueco(&mut tree, root, V, 1200.0);
            let fila = scroller(&mut tree, Some(root), H, [360.0, 80.0]);
            hueco(&mut tree, fila, H, 900.0);
            let campo = TextField::new(&mut tree, fila, campo_opts());
            hueco(&mut tree, fila, H, 900.0);
            hueco(&mut tree, root, V, 1200.0);
            tree.set_ime_keyboard_inset(teclado);
            asentar(&mut tree);
            if pendiente {
                tree.set_style(aviso, estilo(V, [300.0, 90.0]));
            }
            tree.set_focus(Some(campo.widget()));
            asentar(&mut tree);
            assert!(
                cursor_visible(&tree, campo.widget(), teclado),
                "teclado {teclado}, pendiente {pendiente}: {:?}",
                tree.ime_caret_rect(campo.widget())
            );
            quieto(&mut tree, &[root, fila], "horizontal");
        }
    }
}

#[test]
fn h07_cambio_rapido_entre_campos_con_teclado() {
    let (mut tree, root, dentro, _aviso, campo) = anidado(200.0);
    let otro = TextField::new(&mut tree, root, campo_opts());
    asentar(&mut tree);
    tree.set_ime_keyboard_inset(TECLADO);
    for _ in 0..5 {
        for id in [otro.widget(), campo.widget()] {
            tree.set_focus(Some(id));
            asentar(&mut tree);
            exigir_sobre_teclado(&tree, id, "cambio de campo");
        }
        tree.set_focus(Some(otro.widget()));
        tree.set_focus(Some(campo.widget()));
        asentar(&mut tree);
        exigir_sobre_teclado(&tree, campo.widget(), "el último");
    }
    quieto(&mut tree, &[root, dentro], "tras los cambios");
}

#[test]
fn h08_area_anidada_con_teclado() {
    let (mut tree, root) = pagina();
    hueco(&mut tree, root, V, 1200.0);
    let dentro = scroller(&mut tree, Some(root), V, [340.0, 300.0]);
    hueco(&mut tree, dentro, V, 500.0);
    let area = TextArea::new(&mut tree, dentro, area_opts());
    area.set_value(&mut tree, &largo());
    hueco(&mut tree, dentro, V, 500.0);
    hueco(&mut tree, root, V, 1200.0);
    tree.set_ime_keyboard_inset(TECLADO);
    asentar(&mut tree);
    tree.set_focus(Some(area.widget()));
    asentar(&mut tree);
    exigir_sobre_teclado(&tree, area.widget(), "área con teclado");
    quieto(
        &mut tree,
        &[root, dentro, area.widget()],
        "área con teclado",
    );
}

// ------------------------- i: el layout cambia después, en el mismo frame

/// Alto visible del campo entero, no solo de su cursor.
fn alto_visible(tree: &WidgetTree, id: WidgetId) -> [f32; 2] {
    let abs = tree.absolute_rect(id).expect("layout");
    let mut visto = cruzar(abs, [0.0, 0.0, VIEW[0], VIEW[1]]);
    let mut actual = tree.parent(id);
    while let Some(nodo) = actual {
        if tree.scrollable(nodo) {
            visto = cruzar(visto, tree.absolute_rect(nodo).expect("layout"));
        }
        actual = tree.parent(nodo);
    }
    [visto[3], abs[3]]
}

#[test]
fn i01_enfocar_y_despues_insertar_da_lo_mismo_que_al_reves() {
    for alto in [80.0, 300.0, 0.0] {
        let finales = [false, true].map(|primero_el_foco| {
            let mut f = formulario();
            if primero_el_foco {
                f.enfocar();
                f.ensuciar(alto);
            } else {
                f.ensuciar(alto);
                f.enfocar();
            }
            frame(&mut f.tree);
            f.exigir("mensaje y foco");
            let [visto, entero] = alto_visible(&f.tree, f.campo.widget());
            assert!(
                (visto - entero).abs() < 0.6,
                "campo cortado: {visto}/{entero}"
            );
            quieto(&mut f.tree, &[f.root], "mensaje y foco");
            y(&f.tree, f.root)
        });
        // Con el foco primero ya se había acercado: al achicarse el aviso le
        // sobra recorrido y no vuelve atrás (se mueve solo lo necesario).
        if alto >= 20.0 {
            assert_eq!(finales[0], finales[1], "aviso de {alto}");
        }
    }
}

#[test]
fn i02_area_enfocar_y_despues_insertar() {
    for texto in ["", &largo()] {
        let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, texto);
        tree.set_focus(Some(area.widget()));
        tree.set_style(aviso, estilo(V, [300.0, 200.0]));
        frame(&mut tree);
        exigir_cursor(&tree, area.widget(), "área, mensaje después");
        quieto(&mut tree, &[root, area.widget()], "área, mensaje después");
    }
}

#[test]
fn i03_una_vez_pintado_otro_layout_no_mueve_la_pagina() {
    let mut f = formulario();
    f.enfocar();
    frame(&mut f.tree);
    let mostrado = y(&f.tree, f.root);
    for alto in [90.0, 200.0, 400.0] {
        f.ensuciar(alto);
        frame(&mut f.tree);
        assert_eq!(y(&f.tree, f.root), mostrado, "contenido que llega tarde");
    }
    let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, "corto");
    tree.set_focus(Some(area.widget()));
    frame(&mut tree);
    let mostrado = y(&tree, root);
    for alto in [90.0, 200.0, 400.0] {
        tree.set_style(aviso, estilo(V, [300.0, alto]));
        frame(&mut tree);
        assert_eq!(y(&tree, root), mostrado, "área, contenido tardío");
    }
}

#[test]
fn i04_el_scroll_del_usuario_entre_medio_gana() {
    let mut f = formulario();
    f.enfocar();
    f.tree.note_user_interaction();
    f.tree.set_scroll_offset(f.root, [0.0, 150.0]);
    f.ensuciar(80.0);
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), 150.0);
    quieto(&mut f.tree, &[f.root], "scroll del usuario");

    let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, "corto");
    tree.set_focus(Some(area.widget()));
    tree.note_user_interaction();
    tree.set_scroll_offset(root, [0.0, 150.0]);
    tree.set_style(aviso, estilo(V, [300.0, 80.0]));
    frame(&mut tree);
    assert_eq!(y(&tree, root), 150.0, "área");
}

#[test]
fn i05_perder_el_foco_entre_medio_cancela_el_repaso() {
    let mut f = formulario();
    f.enfocar();
    let mostrado = y(&f.tree, f.root);
    f.tree.set_focus(None);
    f.ensuciar(400.0);
    frame(&mut f.tree);
    assert_eq!(y(&f.tree, f.root), mostrado);

    let (mut tree, root, aviso, area) = con_area(TextAreaHeightMode::Fixed, "corto");
    tree.set_focus(Some(area.widget()));
    let mostrado = y(&tree, root);
    tree.set_focus(None);
    tree.set_style(aviso, estilo(V, [300.0, 400.0]));
    frame(&mut tree);
    assert_eq!(y(&tree, root), mostrado, "área");
}

#[test]
fn i06_repintar_entre_medio_no_gasta_el_repaso() {
    let mut f = formulario();
    f.enfocar();
    f.campo.sync_visuals(&mut f.tree);
    f.ensuciar(300.0);
    frame(&mut f.tree);
    f.exigir("con un repintado en medio");
}

#[test]
fn i07_tocar_un_campo_asomado_no_mueve_la_pagina() {
    // El campo asoma 35 de sus 40 px: el cursor se ve.
    let mut f = formulario();
    let arriba = 1200.0 - VIEW[1] + 35.0;
    f.tree.set_scroll_offset(f.root, [0.0, arriba]);
    frame(&mut f.tree);
    let campo = f.campo.widget();
    f.tree
        .set_focus_with_reason(Some(campo), crate::tree::FocusReason::Pointer);
    frame(&mut f.tree);
    assert_eq!(
        y(&f.tree, f.root),
        arriba,
        "el toque no mueve lo que ya se ve"
    );
    // La app sí lo quiere entero.
    f.enfocar();
    frame(&mut f.tree);
    let [visto, entero] = alto_visible(&f.tree, campo);
    assert!((visto - entero).abs() < 0.6, "{visto}/{entero}");
}

#[test]
fn i08_enfocar_mil_veces_no_acumula_listeners() {
    let mut f = formulario();
    let campo = f.campo.widget();
    f.enfocar();
    let base = f
        .tree
        .listener_count(campo, crate::listeners::EventKind::PostLayout);
    for _ in 0..1000 {
        f.tree.set_focus(None);
        f.enfocar();
        f.enfocar();
    }
    assert_eq!(
        f.tree
            .listener_count(campo, crate::listeners::EventKind::PostLayout),
        base
    );
    f.ensuciar(80.0);
    frame(&mut f.tree);
    assert_eq!(
        f.tree
            .listener_count(campo, crate::listeners::EventKind::PostLayout),
        base - 1,
        "se retira al usarse"
    );
}

#[test]
fn h09_con_teclado_el_campo_se_ve_entero_viniendo_de_abajo() {
    // Con el teclado se reserva sitio bajo el cursor para los tiradores: al
    // llegar desde abajo no puede ser a costa de cortar el campo por arriba.
    for teclado_antes in [false, true] {
        let (mut tree, root) = pagina();
        let aviso = caja(&mut tree, root, [300.0, 20.0]);
        hueco(&mut tree, root, V, 1200.0);
        let dentro = scroller(&mut tree, Some(root), V, [340.0, 240.0]);
        hueco(&mut tree, dentro, V, 360.0);
        let campo = TextField::new(&mut tree, dentro, campo_opts());
        hueco(&mut tree, dentro, V, 320.0);
        hueco(&mut tree, root, V, 1800.0);
        frame(&mut tree);
        tree.set_scroll_offset(root, [0.0, 2600.0]);
        frame(&mut tree);
        if teclado_antes {
            tree.set_ime_keyboard_inset_for_test(300.0);
            frame(&mut tree);
        }
        tree.set_style(aviso, estilo(V, [300.0, 56.0]));
        tree.set_focus(Some(campo.widget()));
        frame(&mut tree);
        tree.set_ime_keyboard_inset_for_test(300.0);
        asentar(&mut tree);
        assert!(cursor_visible(&tree, campo.widget(), 300.0));
        let [visto, entero] = alto_visible(&tree, campo.widget());
        assert!((visto - entero).abs() < 0.6, "cortado: {visto}/{entero}");
        quieto(&mut tree, &[root, dentro], "campo entero con teclado");
    }
}

#[test]
fn g09_ensure_rect_visible_y_foco_en_el_mismo_frame() {
    // Sobre el propio campo no cancela: se midió con la geometría vieja.
    let mut f = formulario();
    f.enfocar();
    f.ensuciar(400.0);
    let campo = f.campo.widget();
    let rect = todo(&f.tree, campo);
    f.tree
        .ensure_rect_visible(campo, rect, RevealOptions { margin: 8.0 });
    frame(&mut f.tree);
    f.exigir("foco y ensure sobre el mismo campo");
    // Al revés da lo mismo.
    let mut f = formulario();
    f.ensuciar(400.0);
    f.tree
        .ensure_rect_visible(campo, rect, RevealOptions { margin: 8.0 });
    f.enfocar();
    frame(&mut f.tree);
    f.exigir("ensure y foco");
    // Pedir después que se vea otra cosa es una intención nueva: gana.
    for limpio in [false, true] {
        let mut f = formulario();
        if !limpio {
            f.ensuciar(80.0);
        }
        f.enfocar();
        let aviso = f.aviso;
        assert!(f.tree.ensure_rect_visible(
            aviso,
            [0.0, 0.0, 300.0, 20.0],
            RevealOptions::default()
        ));
        if limpio {
            f.ensuciar(80.0);
        }
        frame(&mut f.tree);
        assert_eq!(y(&f.tree, f.root), 0.0, "se ve lo último que se pidió");
    }
}
