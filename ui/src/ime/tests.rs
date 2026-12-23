//! Tests CPU de integración de [`KeyboardAvoidance`].
//!
//! No hay handlers auto-instalados: cada test encadena MANUALMENTE el orden
//! real del motor `update` → `compute_layout` → `after_layout`. Toda la
//! geometría usa rectángulos FIJOS (sin métricas de fuente) para que los
//! offsets sean deterministas.

use engine::config::FrameInfo;
use engine::taffy::prelude::{auto, length, percent};
use engine::taffy::{
    ExpandedLengthPercentageAuto, FlexDirection, LengthPercentageAuto, Rect, Size, Style,
};
use engine::text_area::{TextArea, TextAreaOpts};
use engine::tree::{Paint, WidgetId, WidgetTree};

use super::{ImeInsetMode, KeyboardAvoidance, KeyboardAvoidanceConfig, RevealPolicy};
use crate::overlay::absolute_rect;

/// Tolerancia de comparación de geometría (px lógicos).
const EPS: f32 = 0.5;

/// Viewport lógica de la mayoría de los tests: 400×600.
const VP: [f32; 2] = [400.0, 600.0];

fn size(width: f32, height: f32) -> Size<f32> {
    Size { width, height }
}

fn frame(viewport: [f32; 2], keyboard_inset: f32) -> FrameInfo {
    FrameInfo {
        viewport,
        keyboard_inset,
        ..FrameInfo::default()
    }
}

/// Bloque de contenido de alto fijo `h` que ocupa el ancho del content.
fn block(h: f32) -> Style {
    Style {
        size: Size {
            width: percent(1.0),
            height: length(h),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// El scroll externo llena la viewport y apila su contenido en columna.
fn scroll_style() -> Style {
    Style {
        size: Size {
            width: percent(1.0),
            height: percent(1.0),
        },
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// El content mide su alto en automático (`auto`), sin encogerse: el spacer
/// final decide el overflow.
fn content_style() -> Style {
    Style {
        size: Size {
            width: percent(1.0),
            height: auto(),
        },
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Raíz scrolleable SIN wrapper, con el gap/padding del fixture de regresión.
fn root_scroll_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        gap: Size {
            width: length(0.0),
            height: length(12.0),
        },
        padding: Rect {
            left: length(16.0),
            top: length(16.0),
            right: length(16.0),
            bottom: length(16.0),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Spacer dedicado con `width: 0` explícito (el caso que Taffy descartaba).
fn zero_width_spacer_style() -> Style {
    Style {
        size: Size {
            width: length(0.0),
            height: length(0.0),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Fixture de regresión reducido: raíz scrolleable real, hijos fixed en flujo
/// Y y spacer final. No replica el árbol gigante de la app.
fn root_scroll_tree(
    heights: &[f32],
    spacer_style: Style,
) -> (WidgetTree, WidgetId, WidgetId, Vec<WidgetId>) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, root_scroll_style(), Paint::None);
    tree.set_scrollable(root, true);
    let blocks: Vec<WidgetId> = heights
        .iter()
        .map(|height| tree.create_widget(Some(root), block(*height), Paint::None))
        .collect();
    for &id in &blocks {
        tree.set_focusable(id, true);
    }
    let spacer = tree.create_widget(Some(root), spacer_style, Paint::None);
    (tree, root, spacer, blocks)
}

/// Árbol canónico: raíz → scroll externo → content → bloques fijos → spacer.
struct Rig {
    tree: WidgetTree,
    root: WidgetId,
    scroll: WidgetId,
    content: WidgetId,
    spacer: WidgetId,
    blocks: Vec<WidgetId>,
}

impl Rig {
    fn new(heights: &[f32]) -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(Some(root), scroll_style(), Paint::None);
        // Precondición REAL del contrato: sin el flag, `scroll_max` siempre es
        // 0 y ningún reveal puede moverse.
        tree.set_scrollable(scroll, true);
        let content = tree.create_widget(Some(scroll), content_style(), Paint::None);

        let blocks: Vec<WidgetId> = heights
            .iter()
            .map(|h| tree.create_widget(Some(content), block(*h), Paint::None))
            .collect();
        tree.set_focusable(root, true);
        for &id in &blocks {
            tree.set_focusable(id, true);
        }
        let spacer = tree.create_widget(Some(content), block(0.0), Paint::None);

        Self {
            tree,
            root,
            scroll,
            content,
            spacer,
            blocks,
        }
    }

    fn compute(&mut self, viewport: [f32; 2]) -> bool {
        self.tree
            .compute_layout(self.root, size(viewport[0], viewport[1]))
    }

    fn offset_y(&self) -> f32 {
        self.tree.scroll_offset(self.scroll)[1]
    }

    fn max_y(&self) -> f32 {
        self.tree.scroll_max(self.scroll)[1]
    }

    fn bottom_of(&self, id: WidgetId) -> f32 {
        let rect = absolute_rect(&self.tree, id).expect("layout computado del objetivo");
        rect[1] + rect[3]
    }
}

// ---------------------------------------------------------------------
// 0. Ownership: el primer update desactiva la evitación automática del
//    árbol (opt-out) sin reserva por app. En host no hay inset inyectado,
//    así que el padding de raíz no cambia; el flag queda en false.
// ---------------------------------------------------------------------
#[test]
fn first_update_disables_tree_auto_avoidance_and_stays_idempotent() {
    let mut rig = Rig::new(&[100.0, 500.0]);
    assert!(rig.tree.ime_auto_avoidance(), "default del motor: activo");
    assert!(rig.compute(VP));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    let frame = frame(VP, 0.0);

    assert!(
        avoid.update(&mut rig.tree, &frame),
        "el primer update reconcilia el min_size del spacer"
    );
    assert!(
        !rig.tree.ime_auto_avoidance(),
        "el helper toma ownership y desactiva la evitación automática"
    );
    assert_eq!(
        rig.tree.root_content_insets(),
        [0.0; 4],
        "el opt-out no inventa insets de sistema"
    );

    let revision = rig.tree.revision();
    assert!(
        !avoid.update(&mut rig.tree, &frame),
        "segundo update quieto: sin mutaciones"
    );
    assert_eq!(rig.tree.revision(), revision, "opt-out idempotente");
    assert!(!rig.tree.ime_auto_avoidance());
}

#[test]
fn pan_inside_new_max_survives_ime_close_without_jumping_to_focus() {
    // 900 de contenido: max 300 sin teclado y 600 con spacer 300.
    let mut rig = Rig::new(&[200.0, 200.0, 500.0]);
    assert!(rig.compute(VP));
    rig.tree.set_focus(Some(rig.blocks[2]));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    let mut revealed = rig.tree.scroll_offset(rig.scroll);

    // Pan manual dentro del rango visible; el foco sigue en el bloque bajo
    // (un reveal al cerrar saltaría a su posición, ~600).
    revealed[1] = 150.0;
    assert_eq!(rig.tree.set_scroll_offset(rig.scroll, revealed), revealed);

    assert!(avoid.update(&mut rig.tree, &frame(VP, 0.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        revealed,
        "al cerrar solo se clampa: el pan dentro del nuevo máximo se conserva"
    );
}

#[test]
fn first_update_with_ime_zero_clamps_without_revealing() {
    // Contenido 800 en viewport 600: max 200. Primero se lleva el offset al
    // máximo y luego se reduce el contenido SIN tocar el offset (queda fuera
    // de rango).
    let mut rig = Rig::new(&[300.0, 500.0]);
    let mut spacer_style = rig.tree.style(rig.spacer).clone();
    spacer_style.size.height = length(0.0);
    spacer_style.flex_shrink = 0.0;
    spacer_style.min_size.width = length(1.0);
    rig.tree.set_style(rig.spacer, spacer_style);
    assert!(rig.compute(VP));
    assert!((rig.max_y() - 200.0).abs() < EPS);
    assert_eq!(
        rig.tree.set_scroll_offset(rig.scroll, [0.0, 200.0]),
        [0.0, 200.0]
    );

    rig.tree.set_style(rig.blocks[0], block(100.0));
    assert!(rig.compute(VP));
    assert!(rig.max_y().abs() < EPS);
    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        [0.0, 200.0],
        "el layout no resetea el offset fuera de rango"
    );

    // Foco FUERA del scroll: aunque se programara un reveal no sería válido.
    rig.tree.set_focus(Some(rig.root));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(avoid.update(&mut rig.tree, &frame(VP, 0.0)));
    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        [0.0, 0.0],
        "primer update con IME 0: solo clamp, sin reveal al foco"
    );
    avoid.after_layout(&mut rig.tree, VP);
    assert_eq!(rig.offset_y(), 0.0, "clamp estable");
}

// ---------------------------------------------------------------------
// 1. Inset real + exact fit: spacer 300, scroll_max crece, foco revelado.
// ---------------------------------------------------------------------
#[test]
fn keyboard_inset_reserves_spacer_and_reveals_exact_fit_focus() {
    // 100 + 500 = 600: el content cabe EXACTO en la viewport (sin overflow).
    let mut rig = Rig::new(&[100.0, 500.0]);
    assert!(rig.compute(VP));
    assert_eq!(
        rig.tree.children(rig.content).last().copied(),
        Some(rig.spacer),
        "el spacer debe ser el último hijo directo del content"
    );
    assert!(
        (rig.tree.layout(rig.spacer).expect("spacer").size.height - 0.0).abs() < f32::EPSILON,
        "el spacer arranca a 0"
    );
    assert!(
        rig.max_y().abs() < f32::EPSILON,
        "un content que cabe exacto no debe scrollear"
    );

    let focus = rig.blocks[1];
    rig.tree.set_focus(Some(focus));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert_eq!(avoid.scroll(), rig.scroll);
    assert_eq!(avoid.spacer(), rig.spacer);
    assert!(avoid.is_alive(&rig.tree));

    assert!(
        avoid.update(&mut rig.tree, &frame(VP, 300.0)),
        "el inset nuevo debe reportar trabajo"
    );
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(300.0),
        "el spacer reserva el inset REAL del teclado"
    );
    assert_eq!(
        rig.tree.style(rig.spacer).flex_shrink,
        0.0,
        "el spacer no puede encogerse para liberar sitio"
    );

    assert!(rig.compute(VP));
    assert!(
        (rig.max_y() - 300.0).abs() < EPS,
        "el overflow debe crecer exactamente el inset: {}",
        rig.max_y()
    );

    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        (rig.offset_y() - 300.0).abs() < EPS,
        "el foco alto se alinea por abajo: {}",
        rig.offset_y()
    );
    // Zona visible con teclado: 0..=(600 − 300).
    assert!(
        (rig.bottom_of(focus) - 300.0).abs() < EPS,
        "el borde inferior del foco debe quedar en viewport − inset: {}",
        rig.bottom_of(focus)
    );
}

// ---------------------------------------------------------------------
// 2. Foco ya visible: el offset existente NO se resetea.
// ---------------------------------------------------------------------
#[test]
fn already_visible_focus_keeps_existing_offset() {
    let mut rig = Rig::new(&[200.0, 100.0, 300.0]);
    assert!(rig.compute(VP));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    assert!((rig.max_y() - 300.0).abs() < EPS);

    // Pre-scroll: el bloque medio (200..300) queda visible en 0..100.
    let applied = rig.tree.set_scroll_offset(rig.scroll, [0.0, 200.0]);
    assert!((applied[1] - 200.0).abs() < EPS);

    rig.tree.set_focus(Some(rig.blocks[1]));
    avoid.update(&mut rig.tree, &frame(VP, 300.0));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    assert!(
        (rig.offset_y() - 200.0).abs() < EPS,
        "un foco ya visible conserva el offset: {}",
        rig.offset_y()
    );
}

// ---------------------------------------------------------------------
// 3. Segundo ciclo idéntico: update=false, sin mutaciones ni bucle.
// ---------------------------------------------------------------------
#[test]
fn repeated_update_after_layout_is_quiet_and_keeps_revision() {
    let mut rig = Rig::new(&[100.0, 500.0]);
    assert!(rig.compute(VP));
    rig.tree.set_focus(Some(rig.blocks[1]));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    let revision = rig.tree.revision();
    let offset = rig.tree.scroll_offset(rig.scroll);

    assert!(
        !avoid.update(&mut rig.tree, &frame(VP, 300.0)),
        "sin cambios relevantes `update` no debe pedir trabajo"
    );
    // El consumidor re-encadena el frame completo aunque update sea quieto.
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    assert_eq!(
        rig.tree.revision(),
        revision,
        "un ciclo quieto no debe mutar el árbol (ni re-scrollear)"
    );
    assert_eq!(rig.tree.scroll_offset(rig.scroll), offset);
}

// ---------------------------------------------------------------------
// 4. Cierre del IME: spacer 0 y offset CLAMP a scroll_max (nunca reset 0).
// ---------------------------------------------------------------------
#[test]
fn closing_ime_zeroes_spacer_and_clamps_offset_to_new_max() {
    // 200 + 200 + 500 = 900 > 600: overflow inicial de 300.
    let mut rig = Rig::new(&[200.0, 200.0, 500.0]);
    assert!(rig.compute(VP));
    assert!((rig.max_y() - 300.0).abs() < EPS);

    let focus = rig.blocks[2];
    rig.tree.set_focus(Some(focus));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    let open_offset = rig.offset_y();
    assert!(
        (open_offset - 600.0).abs() < EPS,
        "con teclado abierto el foco va al fondo visible: {open_offset}"
    );

    assert!(
        avoid.update(&mut rig.tree, &frame(VP, 0.0)),
        "el cierre del IME es un cambio relevante"
    );
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(0.0),
        "sin teclado el spacer vuelve a 0"
    );
    assert!(rig.compute(VP));
    assert!(
        (rig.max_y() - 300.0).abs() < EPS,
        "el máximo vuelve al overflow real del content: {}",
        rig.max_y()
    );

    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        (rig.offset_y() - 300.0).abs() < EPS,
        "el offset se clampa al nuevo máximo, no se resetea a 0: {}",
        rig.offset_y()
    );
    assert!(rig.offset_y() > 0.0);
}

// ---------------------------------------------------------------------
// 5. ViewportResize: spacer 0, sin doble inset, reveal contra viewport ya
//    reducida.
// ---------------------------------------------------------------------
#[test]
fn viewport_resize_mode_keeps_spacer_zero_and_uses_reduced_viewport() {
    let mut rig = Rig::new(&[150.0, 200.0, 150.0]);
    assert!(rig.compute(VP));
    assert!(rig.max_y().abs() < f32::EPSILON);

    let focus = rig.blocks[1];
    rig.tree.set_focus(Some(focus));
    let mut avoid =
        KeyboardAvoidance::new(rig.scroll, rig.spacer).with_config(KeyboardAvoidanceConfig {
            mode: ImeInsetMode::ViewportResize,
            reveal_policy: RevealPolicy::Nearest,
        });

    // Línea base sin teclado: el foco está visible y el spacer sigue a 0.
    avoid.update(&mut rig.tree, &frame(VP, 0.0));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    assert!(rig.offset_y().abs() < f32::EPSILON);

    // El teclado encoge la viewport: el inset NO se vuelve a reservar.
    avoid.update(&mut rig.tree, &frame([400.0, 300.0], 300.0));
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(0.0),
        "en ViewportResize el spacer no reserva el inset"
    );
    assert!(rig.compute([400.0, 300.0]));
    assert!(
        (rig.max_y() - 200.0).abs() < EPS,
        "el máximo es solo el overflow del content (sin inset extra): {}",
        rig.max_y()
    );

    avoid.after_layout(&mut rig.tree, [400.0, 300.0]);
    assert!(
        (rig.offset_y() - 50.0).abs() < EPS,
        "el reveal usa la viewport YA reducida (350 − 300): {}",
        rig.offset_y()
    );
    assert!(
        (rig.bottom_of(focus) - 300.0).abs() < EPS,
        "el borde inferior debe quedar en la viewport reducida: {}",
        rig.bottom_of(focus)
    );
}

// ---------------------------------------------------------------------
// 6. IDs muertos y spacer descolgado: guards sin pánico ni mutaciones.
// ---------------------------------------------------------------------
#[test]
fn dead_and_detached_handles_are_ignored_without_panic() {
    let mut rig = Rig::new(&[600.0]);
    assert!(rig.compute(VP));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(avoid.is_alive(&rig.tree));

    // Spacer descolgado keep-alive: sigue vivo, deja de ser descendiente.
    let blocks = rig.blocks.clone();
    rig.tree.set_children(rig.content, &blocks);
    assert!(rig.tree.contains(rig.spacer), "keep-alive: no se destruye");
    assert!(!avoid.is_alive(&rig.tree));
    avoid.update(&mut rig.tree, &frame(VP, 300.0));
    avoid.after_layout(&mut rig.tree, VP);
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(0.0),
        "un spacer descolgado no debe re-estilizarse"
    );
    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        [0.0, 0.0],
        "un spacer descolgado no puede mover el scroll"
    );

    // Scroller muerto: el subárbol del content desaparece, el spacer
    // descolgado sobrevive y todo acceso posterior es guardado.
    rig.tree.remove(rig.scroll);
    assert!(!rig.tree.contains(rig.scroll));
    assert!(!avoid.is_alive(&rig.tree));
    avoid.update(&mut rig.tree, &frame(VP, 300.0));
    avoid.after_layout(&mut rig.tree, VP);
    assert!(rig.tree.contains(rig.spacer), "el descolgado sigue vivo");
}

// ---------------------------------------------------------------------
// 7. Foco FUERA del scroll: no se programa revelado ni se toca el offset.
// ---------------------------------------------------------------------
#[test]
fn focus_outside_scroll_does_not_reveal() {
    let mut rig = Rig::new(&[600.0]);
    assert!(rig.compute(VP));
    let outside = rig
        .tree
        .create_widget(Some(rig.root), block(20.0), Paint::None);
    rig.tree.set_focusable(outside, true);
    rig.tree.set_focus(Some(outside));

    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(avoid.is_alive(&rig.tree));
    avoid.update(&mut rig.tree, &frame(VP, 300.0));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    assert!(
        rig.offset_y().abs() < f32::EPSILON,
        "un foco ajeno al scroll no puede revelarse: {}",
        rig.offset_y()
    );
}

// ---------------------------------------------------------------------
// 8. on_scroll elimina el scroller durante after_layout: sin IDs muertos.
// ---------------------------------------------------------------------
#[test]
fn scroll_handler_removing_scroller_in_after_layout_is_guarded() {
    let mut rig = Rig::new(&[200.0, 400.0]);
    assert!(rig.compute(VP));
    rig.tree.set_focus(Some(rig.blocks[1]));

    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    assert!((rig.max_y() - 300.0).abs() < EPS);

    // El reveal cambia el offset (0 → 300) y el hook destruye el scroller.
    let scroller = rig.scroll;
    rig.tree.set_on_scroll(
        scroller,
        Box::new(move |tree, _offset| tree.remove(scroller)),
    );

    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        !rig.tree.contains(rig.scroll),
        "el handler eliminó el scroll"
    );
    assert!(
        !rig.tree.contains(rig.spacer),
        "el spacer colgaba del subárbol eliminado"
    );

    // El siguiente frame revalida: no debe tocar ids muertos ni paniquear.
    avoid.update(&mut rig.tree, &frame(VP, 300.0));
    avoid.after_layout(&mut rig.tree, VP);
}

// ---------------------------------------------------------------------
// 9. TextArea anidado (Fixed): su scroll INTERNO se preserva; solo el
//    scroll EXTERNO se mueve.
// ---------------------------------------------------------------------
#[test]
fn nested_text_area_internal_scroll_is_preserved() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scroll = tree.create_widget(Some(root), scroll_style(), Paint::None);
    // Escenario POSITIVO: el scroll externo debe ser scroll container real.
    tree.set_scrollable(scroll, true);
    let content = tree.create_widget(Some(scroll), content_style(), Paint::None);
    let _header = tree.create_widget(Some(content), block(400.0), Paint::None);
    let area = TextArea::new(
        &mut tree,
        content,
        TextAreaOpts {
            width: 360.0,
            height: 160.0,
            ..TextAreaOpts::default()
        },
    );
    let _footer = tree.create_widget(Some(content), block(40.0), Paint::None);
    let spacer = tree.create_widget(Some(content), block(0.0), Paint::None);

    // 60 líneas: el viewport Fixed de 160 px desborda con cualquier métrica
    // de fuente razonable. No se asserta geometría de texto.
    let text = "linea\n".repeat(60);
    area.set_value(&mut tree, &text);
    assert!(tree.compute_layout(root, size(400.0, 600.0)));

    // El foco puede autoscrollear al caret de forma legítima (caret al final):
    // se aplica ANTES de fijar el offset que este test va a preservar.
    area.focus(&mut tree);

    // Baseline inmediatamente anterior al ciclo update → compute → after_layout,
    // sin eventos de foco entre medias.
    let internal = tree.set_scroll_offset(area.widget(), [0.0, 40.0]);
    assert!(
        internal[1] > 0.0,
        "el TextArea debe tener overflow interno para el caso"
    );

    let mut avoid = KeyboardAvoidance::new(scroll, spacer);
    assert!(avoid.update(&mut tree, &frame(VP, 300.0)));
    assert_eq!(tree.style(spacer).size.height, length(300.0));
    assert!(tree.compute_layout(root, size(400.0, 600.0)));
    avoid.after_layout(&mut tree, VP);

    let outer = tree.scroll_offset(scroll);
    assert!(
        outer[1] > 0.0,
        "el scroll externo debe revelar el TextArea: {}",
        outer[1]
    );
    assert_eq!(
        tree.scroll_offset(area.widget()),
        internal,
        "el scroll interno del TextArea no se toca"
    );
    assert_eq!(tree.scroll_offset(area.widget())[0], 0.0, "eje X intacto");

    let rect = absolute_rect(&tree, area.widget()).expect("layout del TextArea");
    let bottom = rect[1] + rect[3];
    assert!(
        bottom <= 300.0 + EPS,
        "el TextArea debe quedar sobre el teclado: {bottom}"
    );
}

// ---------------------------------------------------------------------
// 10. Objetivo MÁS ALTO que la zona visible: Nearest alinea por ABAJO,
//     sin limitarse a clamar al máximo del scroll.
// ---------------------------------------------------------------------
#[test]
fn tall_focus_with_nearest_aligns_target_bottom() {
    // 100 + 600 + 300 = 1000: máximo inicial 400.
    let mut rig = Rig::new(&[100.0, 600.0, 300.0]);
    assert!(rig.compute(VP));
    assert!((rig.max_y() - 400.0).abs() < EPS);

    let focus = rig.blocks[1];
    rig.tree.set_focus(Some(focus));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));

    let max = rig.max_y();
    assert!(
        (max - 700.0).abs() < EPS,
        "el spacer añade 300 al overflow: {max}"
    );

    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        (rig.offset_y() - 400.0).abs() < EPS,
        "alinear 700 (fondo del foco) con 300 exige 400: {}",
        rig.offset_y()
    );
    assert!(
        rig.offset_y() < max,
        "el reveal no debe limitarse a bajar al máximo"
    );
    assert!(
        (rig.bottom_of(focus) - 300.0).abs() < EPS,
        "el borde inferior del objetivo alto se alinea abajo: {}",
        rig.bottom_of(focus)
    );
}

// ---------------------------------------------------------------------
// 11. F1: cambio de foco en el MISMO frame (spacer sin cambios) exige un
//     `update`=true one-shot y un reveal nuevo.
// ---------------------------------------------------------------------
#[test]
fn focus_change_in_same_frame_requests_one_shot_reveal() {
    let mut rig = Rig::new(&[100.0, 500.0]);
    assert!(rig.compute(VP));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    // Primer ciclo: foco arriba (visible) → no hay desplazamiento.
    rig.tree.set_focus(Some(rig.blocks[0]));
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        rig.offset_y().abs() < f32::EPSILON,
        "el foco superior no debe scrollear: {}",
        rig.offset_y()
    );

    // Mismo FrameInfo (inset/viewport sin cambios): solo cambia el foco.
    rig.tree.set_focus(Some(rig.blocks[1]));
    assert!(
        avoid.update(&mut rig.tree, &frame(VP, 300.0)),
        "un foco nuevo debe pedir un frame aunque el spacer no cambie"
    );
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    assert!(
        (rig.offset_y() - 300.0).abs() < EPS,
        "el foco alto se revela al cambiar de foco: {}",
        rig.offset_y()
    );
    assert!(
        (rig.bottom_of(rig.blocks[1]) - 300.0).abs() < EPS,
        "el borde inferior debe quedar en viewport − inset: {}",
        rig.bottom_of(rig.blocks[1])
    );
}

// ---------------------------------------------------------------------
// 12. F2: si el spacer deja de ser el ÚLTIMO hijo directo del content,
//     la precondición estructural falla: update=false sin mutar nada.
// ---------------------------------------------------------------------
#[test]
fn spacer_not_last_child_disables_update_without_mutation() {
    let mut rig = Rig::new(&[600.0]);
    assert!(rig.compute(VP));
    // Foco real: sin él un helper incompleto acertaría `false` por accidente.
    rig.tree.set_focus(Some(rig.blocks[0]));

    // Hermano VIVO y descendiente del scroll, creado DESPUÉS del spacer.
    let late = rig
        .tree
        .create_widget(Some(rig.content), block(20.0), Paint::None);
    assert_eq!(rig.tree.parent(late), Some(rig.content));
    assert!(rig.tree.contains(late), "el hermano posterior sigue vivo");
    assert_ne!(
        rig.tree.children(rig.content).last().copied(),
        Some(rig.spacer),
        "el spacer ya no es el último hijo directo"
    );

    let revision = rig.tree.revision();
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);
    assert!(
        !avoid.update(&mut rig.tree, &frame(VP, 300.0)),
        "spacer no-último: no hay trabajo válido"
    );
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(0.0),
        "la precondición rota no debe re-estilizar el spacer"
    );
    assert_eq!(
        rig.tree.revision(),
        revision,
        "un update descartado no debe mutar el árbol"
    );
    assert_eq!(rig.tree.scroll_offset(rig.scroll), [0.0, 0.0]);

    avoid.after_layout(&mut rig.tree, VP);
    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        [0.0, 0.0],
        "after_layout tampoco debe mover un scroll inválido"
    );
}

// ---------------------------------------------------------------------
// 13. F3: cierre del IME SIN foco: clamp del offset existente al nuevo
//     máximo (>0), nunca reset a 0.
// ---------------------------------------------------------------------
#[test]
fn closing_ime_without_focus_clamps_existing_offset_to_new_max() {
    let mut rig = Rig::new(&[200.0, 200.0, 500.0]);
    assert!(rig.compute(VP));
    rig.tree.set_focus(Some(rig.blocks[2]));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        (rig.offset_y() - 600.0).abs() < EPS,
        "con teclado abierto el foco va al fondo: {}",
        rig.offset_y()
    );

    // Sin foco, el cierre solo puede CLAMPAR el offset vigente.
    rig.tree.set_focus(None);
    assert!(avoid.update(&mut rig.tree, &frame(VP, 0.0)));
    assert!(rig.compute(VP));
    assert!((rig.max_y() - 300.0).abs() < EPS);

    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        (rig.offset_y() - 300.0).abs() < EPS,
        "el offset se clampa al nuevo máximo, no se resetea: {}",
        rig.offset_y()
    );
    assert!(rig.offset_y() > 0.0);
}

// ---------------------------------------------------------------------
// 14. F4a: `Top` alinea un objetivo YA VISIBLE por arriba (Nearest lo
//     dejaría en 0).
// ---------------------------------------------------------------------
#[test]
fn top_policy_aligns_visible_target_top_explicitly() {
    let mut rig = Rig::new(&[200.0, 60.0, 600.0]);
    assert!(rig.compute(VP));
    let target = rig.blocks[1];
    rig.tree.set_focus(Some(target));

    let mut avoid =
        KeyboardAvoidance::new(rig.scroll, rig.spacer).with_config(KeyboardAvoidanceConfig {
            mode: ImeInsetMode::KeyboardInset,
            reveal_policy: RevealPolicy::Top,
        });
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);

    assert!(
        (rig.offset_y() - 200.0).abs() < EPS,
        "Top debe alinear el borde superior visible (Nearest dejaba 0): {}",
        rig.offset_y()
    );
    let rect = absolute_rect(&rig.tree, target).expect("layout del objetivo");
    assert!(
        rect[1].abs() < EPS,
        "el borde superior del objetivo queda en 0: {}",
        rect[1]
    );
}

// ---------------------------------------------------------------------
// 15. F4b: `Bottom` alinea un objetivo YA VISIBLE por abajo (Nearest
//     conservaría el offset 400).
// ---------------------------------------------------------------------
#[test]
fn bottom_policy_aligns_visible_target_bottom_explicitly() {
    let mut rig = Rig::new(&[600.0, 60.0, 200.0]);
    assert!(rig.compute(VP));
    let target = rig.blocks[1];
    rig.tree.set_focus(Some(target));

    let mut avoid =
        KeyboardAvoidance::new(rig.scroll, rig.spacer).with_config(KeyboardAvoidanceConfig {
            mode: ImeInsetMode::KeyboardInset,
            reveal_policy: RevealPolicy::Bottom,
        });
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));

    // El objetivo (600..660) ya es visible con offset 400 (200..260).
    let applied = rig.tree.set_scroll_offset(rig.scroll, [0.0, 400.0]);
    assert!((applied[1] - 400.0).abs() < EPS);
    avoid.after_layout(&mut rig.tree, VP);

    assert!(
        (rig.offset_y() - 360.0).abs() < EPS,
        "Bottom debe alinear el borde inferior visible (Nearest dejaba 400): {}",
        rig.offset_y()
    );
    assert!(
        (rig.bottom_of(target) - 300.0).abs() < EPS,
        "el borde inferior del objetivo queda en viewport − inset: {}",
        rig.bottom_of(target)
    );
}

// ---------------------------------------------------------------------
// 16. F5: inset NaN/negativo se sanea a 0 sin repetir trabajo; y
//     `after_layout` con layout sucio NO consume el pending.
// ---------------------------------------------------------------------
#[test]
fn nan_and_negative_insets_sanitize_and_premature_after_layout_keeps_pending() {
    let mut rig = Rig::new(&[100.0, 500.0]);
    assert!(rig.compute(VP));
    rig.tree.set_focus(Some(rig.blocks[1]));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    avoid.update(&mut rig.tree, &frame(VP, f32::NAN));
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(0.0),
        "un inset NaN debe sanearse a 0"
    );
    assert!(
        !avoid.update(&mut rig.tree, &frame(VP, f32::NAN)),
        "el mismo NaN saneado no debe repetir trabajo"
    );
    assert_eq!(rig.tree.style(rig.spacer).size.height, length(0.0));

    avoid.update(&mut rig.tree, &frame(VP, -120.0));
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(0.0),
        "un inset negativo debe sanearse a 0"
    );
    assert!(
        !avoid.update(&mut rig.tree, &frame(VP, -120.0)),
        "el mismo negativo saneado no debe repetir trabajo"
    );

    // Abrir el IME deja el layout SUCIO por la mutación del spacer.
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert_eq!(rig.tree.style(rig.spacer).size.height, length(300.0));

    // after_layout ANTES de compute: no puede consumir el pending con
    // geometría vieja (scroll_max aún es 0).
    avoid.after_layout(&mut rig.tree, VP);
    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        [0.0, 0.0],
        "layout sucio: el pending debe conservarse"
    );

    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    assert!(
        (rig.offset_y() - 300.0).abs() < EPS,
        "tras el layout fresco el pending se consume: {}",
        rig.offset_y()
    );
    assert!(
        (rig.bottom_of(rig.blocks[1]) - 300.0).abs() < EPS,
        "el foco alto queda sobre el teclado: {}",
        rig.bottom_of(rig.blocks[1])
    );
}

// ---------------------------------------------------------------------
// 17. F7: foco nuevo con el layout YA sucio por el consumidor (spacer sin
//     cambios): `update`=true UNA vez, segundo update=false, after_layout
//     sucio conserva el pending y el reveal llega tras compute.
// ---------------------------------------------------------------------
#[test]
fn focus_change_with_layout_already_dirty_requests_one_shot_frame_then_reveals() {
    let mut rig = Rig::new(&[100.0, 500.0]);
    assert!(rig.compute(VP));
    let mut avoid = KeyboardAvoidance::new(rig.scroll, rig.spacer);

    // IME ya abierto (spacer a 300) y sin foco.
    assert!(avoid.update(&mut rig.tree, &frame(VP, 300.0)));
    assert!(rig.compute(VP));
    avoid.after_layout(&mut rig.tree, VP);
    assert!(rig.offset_y().abs() < f32::EPSILON);

    // El consumidor ensucia el layout y además cambia el foco.
    rig.tree.set_style(rig.blocks[0], block(120.0));
    rig.tree.set_focus(Some(rig.blocks[1]));

    assert!(
        avoid.update(&mut rig.tree, &frame(VP, 300.0)),
        "un foco nuevo con layout sucio debe pedir UN frame extra"
    );
    assert_eq!(
        rig.tree.style(rig.spacer).size.height,
        length(300.0),
        "el spacer no cambia (el inset ya era 300)"
    );

    // Mismo frame ANTES de compute: no puede pedir trabajo para siempre.
    assert!(
        !avoid.update(&mut rig.tree, &frame(VP, 300.0)),
        "la petición de frame es one-shot, no un true perpetuo"
    );

    // after_layout con layout sucio: conserva el pending.
    avoid.after_layout(&mut rig.tree, VP);
    assert_eq!(
        rig.tree.scroll_offset(rig.scroll),
        [0.0, 0.0],
        "layout sucio: no se consume el pending"
    );

    assert!(rig.compute(VP));
    assert!(
        (rig.max_y() - 320.0).abs() < EPS,
        "el bloque alargado suma 20 al overflow: {}",
        rig.max_y()
    );
    avoid.after_layout(&mut rig.tree, VP);

    assert!(
        (rig.offset_y() - 320.0).abs() < EPS,
        "el reveal real usa la geometría fresca: {}",
        rig.offset_y()
    );
    assert!(
        (rig.bottom_of(rig.blocks[1]) - 300.0).abs() < EPS,
        "el foco alto queda sobre el teclado: {}",
        rig.bottom_of(rig.blocks[1])
    );
}

// ---------------------------------------------------------------------
// 18. F8: spacer width=0 con alto positivo. Taffy 0.15.1 descarta su
//     contribución de overflow si `end_extent.width <= 0`; el helper debe
//     garantizar min_width >= 1 sin pisar width. Reproduce con raíz
//     scrolleable real (sin wrapper), gap 12, padding 16 y viewport 360×800.
// ---------------------------------------------------------------------
#[test]
fn zero_width_spacer_contributes_overflow_and_reveals_in_root_scroll() {
    const ROOT_VP: [f32; 2] = [360.0, 800.0];
    const INSET: f32 = 355.0;
    const VISIBLE_BOTTOM: f32 = 445.0;

    // 88 + 3 + 0 + 15 + 600 + gaps 60 + padding 32 = 798: sin teclado cabe
    // EXACTO (scroll_max 0). El spacer final aporta el overflow con el IME.
    let (mut tree, root, spacer, blocks) =
        root_scroll_tree(&[88.0, 3.0, 0.0, 15.0, 600.0], zero_width_spacer_style());
    let focus = blocks[4];
    tree.set_focus(Some(focus));
    assert!(tree.compute_layout(root, size(ROOT_VP[0], ROOT_VP[1])));
    assert!(
        tree.scroll_max(root)[1].abs() < f32::EPSILON,
        "sin teclado el contenido cabe exacto"
    );
    let before = {
        let rect = absolute_rect(&tree, focus).expect("layout del foco");
        rect[1] + rect[3]
    };
    assert!(
        before >= 600.0,
        "el foco debe quedar por debajo de la zona visible: {before}"
    );

    let mut avoid = KeyboardAvoidance::new(root, spacer);
    assert!(avoid.update(&mut tree, &frame(ROOT_VP, INSET)));
    assert_eq!(
        tree.style(spacer).size.height,
        length(INSET),
        "el spacer reserva el inset real"
    );
    assert_eq!(
        tree.style(spacer).size.width,
        length(0.0),
        "el width 0 elegido por el consumidor no se pisa"
    );
    assert!(
        matches!(
            tree.style(spacer).min_size.width.expand(),
            ExpandedLengthPercentageAuto::Length(px) if px >= 1.0
        ),
        "el helper debe garantizar min_width >= 1"
    );

    assert!(tree.compute_layout(root, size(ROOT_VP[0], ROOT_VP[1])));
    let spacer_layout = tree.layout(spacer).expect("layout del spacer");
    assert!(
        spacer_layout.size.width >= 1.0,
        "el ancho efectivo del spacer debe ser positivo: {}",
        spacer_layout.size.width
    );
    assert!(
        (spacer_layout.size.height - INSET).abs() < EPS,
        "el alto efectivo conserva el inset: {}",
        spacer_layout.size.height
    );
    assert!(
        tree.scroll_max(root)[1] > 0.0,
        "el spacer positivo debe aportar overflow Y: {}",
        tree.scroll_max(root)[1]
    );

    avoid.after_layout(&mut tree, ROOT_VP);
    let bottom = {
        let rect = absolute_rect(&tree, focus).expect("layout del foco revelado");
        rect[1] + rect[3]
    };
    assert!(
        bottom <= VISIBLE_BOTTOM + EPS,
        "el foco debe quedar sobre el teclado: {bottom}"
    );

    // Idempotencia: un ciclo quieto no reescribe min_width ni muta el árbol.
    let revision = tree.revision();
    assert!(
        !avoid.update(&mut tree, &frame(ROOT_VP, INSET)),
        "el ciclo quieto no debe pedir trabajo"
    );
    assert_eq!(
        tree.revision(),
        revision,
        "un update quieto no debe reescribir min_width"
    );
    assert!(
        matches!(
            tree.style(spacer).min_size.width.expand(),
            ExpandedLengthPercentageAuto::Length(px) if px >= 1.0
        ),
        "el mínimo garantizado se conserva sin reescritura"
    );
}

// ---------------------------------------------------------------------
// 19. F8b: un min_width explícito suficiente (24 px) se preserva; el helper
//     solo añade el mínimo cuando falta.
// ---------------------------------------------------------------------
#[test]
fn existing_min_width_is_preserved_when_spacer_height_changes() {
    let mut spacer_style = zero_width_spacer_style();
    spacer_style.min_size.width = LengthPercentageAuto::length(24.0);

    let (mut tree, root, spacer, blocks) = root_scroll_tree(&[600.0], spacer_style);
    tree.set_focus(Some(blocks[0]));
    let mut avoid = KeyboardAvoidance::new(root, spacer);

    assert!(avoid.update(&mut tree, &frame([360.0, 800.0], 355.0)));
    assert_eq!(tree.style(spacer).size.height, length(355.0));
    assert_eq!(tree.style(spacer).size.width, length(0.0));
    assert_eq!(
        tree.style(spacer).min_size.width,
        LengthPercentageAuto::length(24.0),
        "un min_width length >= 1 ya elegido no se pisa"
    );

    assert!(tree.compute_layout(root, size(360.0, 800.0)));
    let spacer_layout = tree.layout(spacer).expect("layout del spacer");
    assert!(
        spacer_layout.size.width >= 24.0 - EPS,
        "el ancho efectivo respeta el mínimo existente: {}",
        spacer_layout.size.width
    );
}

// ---------------------------------------------------------------------
// 20. F8c: `min_width: length(0)` no garantiza ancho efectivo positivo;
//     el helper lo eleva a 1 lógico sin pisar el `width: 0`.
// ---------------------------------------------------------------------
#[test]
fn zero_length_min_width_is_raised_to_one() {
    let mut spacer_style = zero_width_spacer_style();
    spacer_style.min_size.width = LengthPercentageAuto::length(0.0);

    let (mut tree, root, spacer, blocks) = root_scroll_tree(&[600.0], spacer_style);
    tree.set_focus(Some(blocks[0]));
    let mut avoid = KeyboardAvoidance::new(root, spacer);

    assert!(avoid.update(&mut tree, &frame([360.0, 800.0], 355.0)));
    assert_eq!(tree.style(spacer).size.height, length(355.0));
    assert_eq!(
        tree.style(spacer).size.width,
        length(0.0),
        "el width 0 elegido por el consumidor no se pisa"
    );
    assert_eq!(
        tree.style(spacer).min_size.width,
        LengthPercentageAuto::length(1.0),
        "un min_width length < 1 se eleva al mínimo de 1"
    );

    assert!(tree.compute_layout(root, size(360.0, 800.0)));
    let spacer_layout = tree.layout(spacer).expect("layout del spacer");
    assert!(
        spacer_layout.size.width >= 1.0,
        "el ancho efectivo debe ser positivo: {}",
        spacer_layout.size.width
    );
    assert!(
        (spacer_layout.size.height - 355.0).abs() < EPS,
        "el alto efectivo conserva el inset: {}",
        spacer_layout.size.height
    );
}

// ---------------------------------------------------------------------
// 21. F8d: `min_width: length(0.5)` tampoco llega al mínimo lógico; el
//     helper lo eleva a 1 sin tocar el `width: 0`.
// ---------------------------------------------------------------------
#[test]
fn subpixel_length_min_width_is_raised_to_one() {
    let mut spacer_style = zero_width_spacer_style();
    spacer_style.min_size.width = LengthPercentageAuto::length(0.5);

    let (mut tree, root, spacer, blocks) = root_scroll_tree(&[600.0], spacer_style);
    tree.set_focus(Some(blocks[0]));
    let mut avoid = KeyboardAvoidance::new(root, spacer);

    assert!(avoid.update(&mut tree, &frame([360.0, 800.0], 355.0)));
    assert_eq!(tree.style(spacer).size.height, length(355.0));
    assert_eq!(
        tree.style(spacer).size.width,
        length(0.0),
        "el width 0 elegido por el consumidor no se pisa"
    );
    assert_eq!(
        tree.style(spacer).min_size.width,
        LengthPercentageAuto::length(1.0),
        "un min_width length 0.5 se eleva al mínimo de 1"
    );

    assert!(tree.compute_layout(root, size(360.0, 800.0)));
    let spacer_layout = tree.layout(spacer).expect("layout del spacer");
    assert!(
        spacer_layout.size.width >= 1.0,
        "el ancho efectivo debe ser positivo: {}",
        spacer_layout.size.width
    );
    assert!(
        (spacer_layout.size.height - 355.0).abs() < EPS,
        "el alto efectivo conserva el inset: {}",
        spacer_layout.size.height
    );
}

// ---------------------------------------------------------------------
// 22. F8e: un min_width percent positivo (0.5 = 50 %, NO 50 px) se
//     conserva; con un padre de ancho disponible positivo el spacer aporta
//     ancho efectivo y el ciclo quieto no reescribe el estilo.
// ---------------------------------------------------------------------
#[test]
fn positive_percent_min_width_is_preserved() {
    let mut spacer_style = zero_width_spacer_style();
    spacer_style.min_size.width = LengthPercentageAuto::percent(0.5);

    let (mut tree, root, spacer, blocks) = root_scroll_tree(&[600.0], spacer_style);
    tree.set_focus(Some(blocks[0]));
    let mut avoid = KeyboardAvoidance::new(root, spacer);

    assert!(avoid.update(&mut tree, &frame([360.0, 800.0], 355.0)));
    assert_eq!(tree.style(spacer).size.height, length(355.0));
    assert_eq!(
        tree.style(spacer).size.width,
        length(0.0),
        "el width 0 elegido por el consumidor no se pisa"
    );
    assert_eq!(
        tree.style(spacer).min_size.width,
        LengthPercentageAuto::percent(0.5),
        "un min_width percent positivo se conserva (0.5 = 50 %, no 50 px)"
    );

    assert!(tree.compute_layout(root, size(360.0, 800.0)));
    let spacer_layout = tree.layout(spacer).expect("layout del spacer");
    assert!(
        spacer_layout.size.width >= 1.0,
        "el 50 % de un padre con ancho disponible positivo es >= 1: {}",
        spacer_layout.size.width
    );
    assert!(
        (spacer_layout.size.height - 355.0).abs() < EPS,
        "el alto efectivo conserva el inset: {}",
        spacer_layout.size.height
    );

    // Ciclo quieto tras la geometría fresca: consumir el pendiente de
    // revelado no puede reescribir el estilo del spacer.
    avoid.after_layout(&mut tree, [360.0, 800.0]);
    let revision = tree.revision();
    assert!(
        !avoid.update(&mut tree, &frame([360.0, 800.0], 355.0)),
        "el ciclo quieto no debe pedir trabajo"
    );
    assert_eq!(
        tree.revision(),
        revision,
        "un update quieto no debe reescribir el min_width"
    );
    assert_eq!(
        tree.style(spacer).min_size.width,
        LengthPercentageAuto::percent(0.5),
        "el mínimo percent positivo se conserva sin reescritura"
    );
    assert_eq!(tree.style(spacer).size.width, length(0.0));
    assert_eq!(tree.style(spacer).size.height, length(355.0));
}
