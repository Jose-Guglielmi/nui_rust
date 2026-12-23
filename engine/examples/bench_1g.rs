//! Benchmark CPU de la fase 1G (texto a gran escala, shaping y edición).
//!
//! ```text
//! cargo run -p engine --release --example bench_1g
//! ```
//!
//! No usa GPU ni ventana: construye [`engine::WidgetTree`]s sobre CPU y mide
//! con [`std::time::Instant`]. Cada escenario hace 3 iteraciones de
//! calentamiento y toma 15 muestras; imprime una línea:
//!
//! ```text
//! nombre | mediana_us | p10_us | p90_us | extra
//! ```
//!
//! `extra` incluye `needs_layout` (consultado ANTES de `compute_layout`), el
//! valor devuelto por `compute_layout`, caret, chars, spans y el delta de
//! shapings del `TextSystem` por muestra. No hay umbrales ni asserts.
//!
//! El escenario `init_widget_tree_new_cold` mide la PRIMERA construcción de
//! `WidgetTree` del proceso con una sola muestra; el resto usa calentamiento y
//! 15 muestras. En edición se mide la operación pública del editor; en
//! `TextArea` Auto se añade `compute_layout` + `build_scene` porque el wrapping
//! cambia la altura. Los escenarios `prepared` reconstruyen el estado fuera del
//! cronómetro; los `steady` reutilizan el árbol y hacen el reset fuera del
//! cronómetro.

use std::time::Instant;

use engine::scene::Scene;
use engine::taffy::prelude::{Size, length};
use engine::taffy::{FlexDirection, Style};
use engine::tree::{Paint, ScrollPolicy, WidgetId, WidgetTree};
use engine::{TextArea, TextAreaHeightMode, TextAreaOpts, TextField, TextFieldOpts};

const WARMUP: usize = 3;
const SAMPLES: usize = 15;
const SIZES: [(usize, &str); 3] = [(1024, "1kb"), (10 * 1024, "10kb"), (50 * 1024, "50kb")];

fn viewport() -> Size<f32> {
    Size {
        width: 1280.0,
        height: 720.0,
    }
}

fn page_viewport() -> Size<f32> {
    Size {
        width: 800.0,
        height: 600.0,
    }
}

fn column_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        ..Style::default()
    }
}

#[derive(Clone, Copy, Default)]
struct Extra {
    needs_layout: Option<bool>,
    compute: Option<bool>,
    widgets: Option<usize>,
    caret: Option<usize>,
    chars: Option<usize>,
    spans: Option<usize>,
    glyphs: Option<usize>,
    shapings: Option<u64>,
}

impl Extra {
    fn describe(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(value) = self.needs_layout {
            parts.push(format!("needs_layout={value}"));
        }
        if let Some(value) = self.compute {
            parts.push(format!("compute={value}"));
        }
        if let Some(value) = self.widgets {
            parts.push(format!("widgets={value}"));
        }
        if let Some(value) = self.caret {
            parts.push(format!("caret={value}"));
        }
        if let Some(value) = self.chars {
            parts.push(format!("chars={value}"));
        }
        if let Some(value) = self.spans {
            parts.push(format!("spans={value}"));
        }
        if let Some(value) = self.glyphs {
            parts.push(format!("glyphs={value}"));
        }
        if let Some(value) = self.shapings {
            parts.push(format!("shapings={value}"));
        }
        if parts.is_empty() {
            "-".to_string()
        } else {
            parts.join(",")
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let position = p * (sorted.len() - 1) as f64;
    let low = position.floor() as usize;
    let high = position.ceil() as usize;
    let fraction = position - low as f64;
    sorted[low] + (sorted[high] - sorted[low]) * fraction
}

fn print_result(name: &str, samples: &mut [f64], extra: Extra) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = percentile(samples, 0.5);
    let p10 = percentile(samples, 0.1);
    let p90 = percentile(samples, 0.9);
    println!(
        "{name} | {median:.2} | {p10:.2} | {p90:.2} | {}",
        extra.describe()
    );
}

fn bench_prepared<S>(
    name: &str,
    mut setup: impl FnMut() -> S,
    mut work: impl FnMut(&mut S) -> Extra,
) {
    for _ in 0..WARMUP {
        let mut state = setup();
        let _ = work(&mut state);
        drop(state);
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    let mut last = Extra::default();
    for _ in 0..SAMPLES {
        let mut state = setup();
        let start = Instant::now();
        let extra = work(&mut state);
        let elapsed = start.elapsed();
        drop(state);
        samples.push(elapsed.as_secs_f64() * 1_000_000.0);
        last = extra;
    }
    print_result(name, &mut samples, last);
}

fn bench_steady<S>(
    name: &str,
    mut state: S,
    mut reset: impl FnMut(&mut S),
    mut work: impl FnMut(&mut S) -> Extra,
) {
    for _ in 0..WARMUP {
        reset(&mut state);
        let _ = work(&mut state);
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    let mut last = Extra::default();
    for _ in 0..SAMPLES {
        reset(&mut state);
        let start = Instant::now();
        let extra = work(&mut state);
        samples.push(start.elapsed().as_secs_f64() * 1_000_000.0);
        last = extra;
    }
    print_result(name, &mut samples, last);
}

fn shaping_delta(before: u64, tree: &WidgetTree) -> Option<u64> {
    Some(tree.text_system().shaping_count().saturating_sub(before))
}

/// Mide la primera construcción de `WidgetTree` del proceso y luego el estado
/// caliente.
fn bench_widget_tree_new() {
    let start = Instant::now();
    let tree = WidgetTree::new();
    let cold = start.elapsed().as_secs_f64() * 1_000_000.0;
    let widgets = tree.len();
    drop(tree);
    print_result(
        "init_widget_tree_new_cold",
        &mut [cold],
        Extra {
            widgets: Some(widgets),
            ..Extra::default()
        },
    );

    for _ in 0..WARMUP {
        drop(WidgetTree::new());
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    let mut last = Extra::default();
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let tree = WidgetTree::new();
        let elapsed = start.elapsed();
        let widgets = tree.len();
        drop(tree);
        samples.push(elapsed.as_secs_f64() * 1_000_000.0);
        last = Extra {
            widgets: Some(widgets),
            ..Extra::default()
        };
    }
    print_result("init_widget_tree_new", &mut samples, last);
}

fn make_text(bytes: usize, accented: bool) -> String {
    let unit = if accented {
        "El rápido pingüino número 7 añade acción y corazón. "
    } else {
        "The quick brown fox jumps over 13 lazy dogs. "
    };
    let mut text = String::with_capacity(bytes + unit.len());
    while text.len() < bytes {
        text.push_str(unit);
    }
    text
}

struct FieldState {
    tree: WidgetTree,
    root: WidgetId,
    field: TextField,
}

fn field_state() -> FieldState {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let field = TextField::new(
        &mut tree,
        root,
        TextFieldOpts {
            width: 600.0,
            height: 36.0,
            clipboard: None,
            ..TextFieldOpts::default()
        },
    );
    tree.compute_layout(root, viewport());
    FieldState { tree, root, field }
}

struct AreaState {
    tree: WidgetTree,
    root: WidgetId,
    area: TextArea,
    scene: Scene,
}

fn area_state() -> AreaState {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let area = TextArea::new(
        &mut tree,
        root,
        TextAreaOpts {
            width: 400.0,
            height: 160.0,
            clipboard: None,
            ..TextAreaOpts::default()
        },
    );
    area.set_height_mode(
        &mut tree,
        TextAreaHeightMode::Auto {
            min_height: 40.0,
            max_height: Some(400.0),
        },
    );
    tree.compute_layout(root, viewport());
    AreaState {
        tree,
        root,
        area,
        scene: Scene::new(),
    }
}

fn area_extra(state: &mut AreaState, before: u64) -> Extra {
    let needs = state.tree.needs_layout(viewport());
    let root = state.root;
    let compute = state.tree.compute_layout(root, viewport());
    state.tree.build_scene(&mut state.scene);
    Extra {
        needs_layout: Some(needs),
        compute: Some(compute),
        widgets: Some(state.tree.len()),
        spans: Some(state.scene.spans().len()),
        shapings: shaping_delta(before, &state.tree),
        ..Extra::default()
    }
}

fn run_field_edits() {
    for &(bytes, label) in SIZES.iter() {
        for accented in [false, true] {
            let kind = if accented { "lat" } else { "ascii" };
            let text = make_text(bytes, accented);
            let chars = text.chars().count();
            let mid = chars / 2;
            let alternate = format!("Z{text}");
            let alternate_chars = alternate.chars().count();

            let mut state = field_state();
            state.field.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            state.field.set_caret(&mut state.tree, mid);
            let name = format!("field_{label}_{kind}_caret_mid");
            bench_steady(
                &name,
                state,
                |s: &mut FieldState| s.field.set_caret(&mut s.tree, 0),
                move |s: &mut FieldState| {
                    let before = s.tree.text_system().shaping_count();
                    s.field.set_caret(&mut s.tree, mid);
                    Extra {
                        caret: Some(s.field.caret()),
                        chars: Some(chars),
                        shapings: shaping_delta(before, &s.tree),
                        ..Extra::default()
                    }
                },
            );

            let mut state = field_state();
            state.field.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            state.field.set_caret(&mut state.tree, mid);
            let name = format!("field_{label}_{kind}_select_all");
            bench_steady(
                &name,
                state,
                |s: &mut FieldState| s.field.set_caret(&mut s.tree, mid),
                move |s: &mut FieldState| {
                    let before = s.tree.text_system().shaping_count();
                    s.field.select_all(&mut s.tree);
                    Extra {
                        caret: Some(s.field.caret()),
                        chars: Some(chars),
                        shapings: shaping_delta(before, &s.tree),
                        ..Extra::default()
                    }
                },
            );

            let mut state = field_state();
            state.field.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            let name = format!("field_{label}_{kind}_insert_mid");
            bench_steady(
                &name,
                state,
                |s: &mut FieldState| {
                    s.field.set_value(&mut s.tree, &text);
                    s.field.set_caret(&mut s.tree, mid);
                },
                move |s: &mut FieldState| {
                    let before = s.tree.text_system().shaping_count();
                    s.field.insert_text(&mut s.tree, "x");
                    Extra {
                        caret: Some(s.field.caret()),
                        chars: Some(chars + 1),
                        shapings: shaping_delta(before, &s.tree),
                        ..Extra::default()
                    }
                },
            );

            let mut state = field_state();
            state.field.set_value(&mut state.tree, &text);
            let name = format!("field_{label}_{kind}_set_value");
            bench_steady(
                &name,
                state,
                |s: &mut FieldState| s.field.set_value(&mut s.tree, &text),
                move |s: &mut FieldState| {
                    let before = s.tree.text_system().shaping_count();
                    s.field.set_value(&mut s.tree, &alternate);
                    Extra {
                        caret: Some(s.field.caret()),
                        chars: Some(alternate_chars),
                        shapings: shaping_delta(before, &s.tree),
                        ..Extra::default()
                    }
                },
            );
        }
    }
}

fn run_area_edits() {
    for &(bytes, label) in SIZES.iter() {
        for accented in [false, true] {
            let kind = if accented { "lat" } else { "ascii" };
            let text = make_text(bytes, accented);
            let chars = text.chars().count();
            let mid = chars / 2;
            let alternate = format!("Z{text}");
            let alternate_chars = alternate.chars().count();

            let mut state = area_state();
            state.area.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            state.area.set_caret(&mut state.tree, mid);
            let name = format!("area_auto_{label}_{kind}_caret_mid");
            bench_steady(
                &name,
                state,
                |s: &mut AreaState| s.area.set_caret(&mut s.tree, 0),
                move |s: &mut AreaState| {
                    let before = s.tree.text_system().shaping_count();
                    s.area.set_caret(&mut s.tree, mid);
                    Extra {
                        caret: Some(s.area.caret()),
                        chars: Some(chars),
                        ..area_extra(s, before)
                    }
                },
            );

            let mut state = area_state();
            state.area.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            state.area.set_caret(&mut state.tree, mid);
            let name = format!("area_auto_{label}_{kind}_select_all");
            bench_steady(
                &name,
                state,
                |s: &mut AreaState| s.area.set_caret(&mut s.tree, mid),
                move |s: &mut AreaState| {
                    let before = s.tree.text_system().shaping_count();
                    s.area.select_all(&mut s.tree);
                    Extra {
                        caret: Some(s.area.caret()),
                        chars: Some(chars),
                        ..area_extra(s, before)
                    }
                },
            );

            let mut state = area_state();
            state.area.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            let name = format!("area_auto_{label}_{kind}_insert_mid");
            bench_steady(
                &name,
                state,
                |s: &mut AreaState| {
                    s.area.set_value(&mut s.tree, &text);
                    let root = s.root;
                    s.tree.compute_layout(root, viewport());
                    s.area.set_caret(&mut s.tree, mid);
                },
                move |s: &mut AreaState| {
                    let before = s.tree.text_system().shaping_count();
                    s.area.insert_text(&mut s.tree, "x");
                    Extra {
                        caret: Some(s.area.caret()),
                        chars: Some(chars + 1),
                        ..area_extra(s, before)
                    }
                },
            );

            let mut state = area_state();
            state.area.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            let name = format!("area_auto_{label}_{kind}_set_value");
            bench_steady(
                &name,
                state,
                |s: &mut AreaState| {
                    s.area.set_value(&mut s.tree, &text);
                    let root = s.root;
                    s.tree.compute_layout(root, viewport());
                },
                move |s: &mut AreaState| {
                    let before = s.tree.text_system().shaping_count();
                    s.area.set_value(&mut s.tree, &alternate);
                    Extra {
                        caret: Some(s.area.caret()),
                        chars: Some(alternate_chars),
                        ..area_extra(s, before)
                    }
                },
            );
        }
    }
}

/// Primer y segundo `compute_layout` del mismo texto (caché de shaping).
fn bench_first_second_layout() {
    let text = make_text(10 * 1024, false);
    let chars = text.chars().count();

    bench_prepared(
        "text_first_layout_10kb_auto",
        || {
            let mut state = area_state();
            state.area.set_value(&mut state.tree, &text);
            state
        },
        move |state: &mut AreaState| {
            let before = state.tree.text_system().shaping_count();
            let needs = state.tree.needs_layout(viewport());
            let root = state.root;
            let compute = state.tree.compute_layout(root, viewport());
            Extra {
                needs_layout: Some(needs),
                compute: Some(compute),
                chars: Some(chars),
                shapings: shaping_delta(before, &state.tree),
                ..Extra::default()
            }
        },
    );

    bench_prepared(
        "text_second_layout_10kb_auto",
        || {
            let mut state = area_state();
            state.area.set_value(&mut state.tree, &text);
            let root = state.root;
            state.tree.compute_layout(root, viewport());
            state
        },
        move |state: &mut AreaState| {
            let before = state.tree.text_system().shaping_count();
            let needs = state.tree.needs_layout(viewport());
            let root = state.root;
            let compute = state.tree.compute_layout(root, viewport());
            Extra {
                needs_layout: Some(needs),
                compute: Some(compute),
                chars: Some(chars),
                shapings: shaping_delta(before, &state.tree),
                ..Extra::default()
            }
        },
    );
}

fn make_shaping_text(unit: &str, bytes: usize) -> String {
    let mut text = String::with_capacity(bytes + unit.len());
    while text.len() < bytes {
        text.push_str(unit);
    }
    text
}

struct TextNodeState {
    tree: WidgetTree,
    root: WidgetId,
    scene: Scene,
}

fn text_node_state(content: &str) -> TextNodeState {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let mut style = Style::default();
    style.size.width = length(600.0);
    tree.create_widget(
        Some(root),
        style,
        Paint::Text {
            content: content.to_string(),
            font_size: 14.0,
            color: [0.92, 0.92, 0.96, 1.0],
            family: None,
            weight: None,
        },
    );
    TextNodeState {
        tree,
        root,
        scene: Scene::new(),
    }
}

fn text_node_extra(state: &mut TextNodeState) -> Extra {
    let before = state.tree.text_system().shaping_count();
    let needs = state.tree.needs_layout(viewport());
    let root = state.root;
    let compute = state.tree.compute_layout(root, viewport());
    state.tree.build_scene(&mut state.scene);
    Extra {
        needs_layout: Some(needs),
        compute: Some(compute),
        widgets: Some(state.tree.len()),
        spans: Some(state.scene.spans().len()),
        shapings: shaping_delta(before, &state.tree),
        ..Extra::default()
    }
}

fn run_text_shaping() {
    let emoji = make_shaping_text("Familia 👨‍👩‍👧‍👦, banderas 🇦🇷 🇪🇸, café y pingüino. ", 2 * 1024);
    let cjk = make_shaping_text("漢字かな交じり文、日本語と中文のテキスト。 ", 2 * 1024);

    bench_prepared(
        "text_shaping_emoji_2kb",
        || text_node_state(&emoji),
        text_node_extra,
    );
    bench_prepared(
        "text_shaping_cjk_2kb",
        || text_node_state(&cjk),
        text_node_extra,
    );
}

fn text_grid_state(count: usize) -> TextNodeState {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let mut style = Style::default();
    style.size.width = length(600.0);
    for index in 0..count {
        tree.create_widget(
            Some(root),
            style.clone(),
            Paint::Text {
                content: format!("nodo de texto {index} con acentos áéíóú"),
                font_size: 12.0,
                color: [0.9, 0.9, 0.94, 1.0],
                family: None,
                weight: None,
            },
        );
    }
    tree.compute_layout(root, viewport());
    TextNodeState {
        tree,
        root,
        scene: Scene::new(),
    }
}

fn bench_text_grid_scene() {
    bench_steady(
        "scene_text_1000",
        text_grid_state(1000),
        |_state: &mut TextNodeState| {},
        text_node_extra,
    );
}

fn make_mixed_text(bytes: usize) -> String {
    let mut text = String::with_capacity(bytes + 64);
    let mut line = 0;
    while text.len() < bytes {
        text.push_str(&format!(
            "Hola, Rust 🦀 — línea {line} con acentos áéí 👍🏽\n"
        ));
        line += 1;
    }
    text
}

/// Página scrolleable 800x600 con un `TextArea` Auto (alto completo) dentro.
/// `scroll_by` alterna el signo en cada muestra para no quedar clampado.
struct PageScrollState {
    tree: WidgetTree,
    page: WidgetId,
    scene: Scene,
    scroll_sign: f32,
}

fn page_scroll_state(text: &str) -> PageScrollState {
    let mut tree = WidgetTree::new();
    let page = tree.create_widget(None, column_style(), Paint::None);
    tree.set_scroll_policy(page, ScrollPolicy::VERTICAL);
    let area = TextArea::new(
        &mut tree,
        page,
        TextAreaOpts {
            width: 120.0,
            height: 160.0,
            clipboard: None,
            ..TextAreaOpts::default()
        },
    );
    area.set_height_mode(
        &mut tree,
        TextAreaHeightMode::Auto {
            min_height: 40.0,
            max_height: None,
        },
    );
    area.set_value(&mut tree, text);
    tree.compute_layout(page, page_viewport());
    PageScrollState {
        tree,
        page,
        scene: Scene::new(),
        scroll_sign: 1.0,
    }
}

fn page_scroll_reset(state: &mut PageScrollState) {
    let _ = state
        .tree
        .scroll_by(state.page, 0.0, 40.0 * state.scroll_sign);
    state.scroll_sign = -state.scroll_sign;
}

fn page_scroll_extra(state: &mut PageScrollState) -> Extra {
    state.tree.build_scene(&mut state.scene);
    let glyphs = state
        .scene
        .text_spans()
        .iter()
        .map(|span| span.glyphs.len())
        .sum();
    Extra {
        spans: Some(state.scene.spans().len()),
        glyphs: Some(glyphs),
        ..Extra::default()
    }
}

fn run_page_scroll() {
    for &(bytes, label) in SIZES.iter() {
        let text = make_mixed_text(bytes);
        let name = format!("page_scroll_area_{label}_mixed");
        bench_steady(
            &name,
            page_scroll_state(&text),
            page_scroll_reset,
            page_scroll_extra,
        );
    }
}

fn main() {
    println!(
        "plataforma | {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    bench_widget_tree_new();
    bench_first_second_layout();
    run_field_edits();
    run_area_edits();
    run_text_shaping();
    bench_text_grid_scene();
    run_page_scroll();
}
