//! Benchmark CPU de la fase 1F (layout, escena, scroll, lifecycle y edición).
//!
//! ```text
//! cargo run -p engine --release --example bench_1f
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
//! `extra` incluye `needs_layout` (consultado ANTES de `compute_layout`),
//! el valor devuelto por `compute_layout` (el contrato público siempre
//! devuelve `true` cuando corre), recuentos y, en scroll, offset/max. No hay
//! umbrales ni asserts de tiempo. En edición se mide la operación pública del
//! editor; solo `TextArea` Auto incluye además `compute_layout` + `build_scene`
//! porque el wrapping cambia la altura.
//!
//! Escenario 1 mide montaje + primer layout (el `drop` del árbol queda fuera
//! del cronómetro). Los escenarios 2 y el clamp de scroll reconstruyen el
//! estado en cada muestra (fuera del cronómetro) para que cada medición parta
//! de un baseline limpio. El resto reutiliza el árbol y hace el reset fuera
//! del cronómetro.

use std::time::Instant;

use engine::scene::Scene;
use engine::taffy::prelude::{Size, length};
use engine::taffy::{FlexDirection, Style};
use engine::tree::{Paint, ScrollPolicy, WidgetId, WidgetTree};
use engine::{TextArea, TextAreaHeightMode, TextAreaOpts, TextField, TextFieldOpts};

const WARMUP: usize = 3;
const SAMPLES: usize = 15;
const PER_ROW: usize = 50;
const LEAF_COLOR: [f32; 4] = [0.2, 0.4, 0.6, 1.0];
const ROW_COLOR: [f32; 4] = [0.14, 0.18, 0.24, 1.0];

fn viewport() -> Size<f32> {
    Size {
        width: 1280.0,
        height: 720.0,
    }
}

fn solid(color: [f32; 4]) -> Paint {
    Paint::Solid { color }
}

fn column_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        ..Style::default()
    }
}

fn row_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        ..Style::default()
    }
}

fn leaf_style(size: f32) -> Style {
    Style {
        size: Size {
            width: length(size),
            height: length(size),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

fn scroller_style(height: f32) -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        size: Size {
            width: length(600.0),
            height: length(height),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

fn scroll_item_style(height: f32) -> Style {
    Style {
        size: Size {
            width: length(580.0),
            height: length(height),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

#[derive(Clone, Copy, Default)]
struct Extra {
    needs_layout: Option<bool>,
    compute: Option<bool>,
    widgets: Option<usize>,
    offset: Option<[f32; 2]>,
    max: Option<[f32; 2]>,
    caret: Option<usize>,
    chars: Option<usize>,
    removed: Option<usize>,
    spans: Option<usize>,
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
        if let Some(value) = self.offset {
            parts.push(format!("offset=[{:.1},{:.1}]", value[0], value[1]));
        }
        if let Some(value) = self.max {
            parts.push(format!("max=[{:.1},{:.1}]", value[0], value[1]));
        }
        if let Some(value) = self.caret {
            parts.push(format!("caret={value}"));
        }
        if let Some(value) = self.chars {
            parts.push(format!("chars={value}"));
        }
        if let Some(value) = self.removed {
            parts.push(format!("removed={value}"));
        }
        if let Some(value) = self.spans {
            parts.push(format!("spans={value}"));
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

struct Grid {
    tree: WidgetTree,
    root: WidgetId,
    rows: Vec<WidgetId>,
    leaves: Vec<WidgetId>,
}

fn build_grid(leaf_count: usize, per_row: usize) -> Grid {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let mut rows = Vec::new();
    let mut leaves = Vec::with_capacity(leaf_count);
    let mut remaining = leaf_count;
    while remaining > 0 {
        let row = tree.create_widget(Some(root), row_style(), solid(ROW_COLOR));
        rows.push(row);
        let count = per_row.min(remaining);
        for _ in 0..count {
            leaves.push(tree.create_widget(Some(row), leaf_style(12.0), solid(LEAF_COLOR)));
        }
        remaining -= count;
    }
    Grid {
        tree,
        root,
        rows,
        leaves,
    }
}

fn build_grid_laid_out(leaf_count: usize, per_row: usize) -> Grid {
    let mut grid = build_grid(leaf_count, per_row);
    let root = grid.root;
    grid.tree.compute_layout(root, viewport());
    grid
}

fn build_montaje_grid(leaf_count: usize, per_row: usize) -> (Grid, bool, bool) {
    let mut grid = build_grid(leaf_count, per_row);
    let needs = grid.tree.needs_layout(viewport());
    let root = grid.root;
    let compute = grid.tree.compute_layout(root, viewport());
    (grid, needs, compute)
}

fn bench_montaje(name: &str, leaf_count: usize, per_row: usize) {
    for _ in 0..WARMUP {
        let (grid, _, _) = build_montaje_grid(leaf_count, per_row);
        drop(grid);
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    let mut last = Extra::default();
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let (grid, needs, compute) = build_montaje_grid(leaf_count, per_row);
        let elapsed = start.elapsed();
        let widgets = grid.tree.len();
        drop(grid);
        samples.push(elapsed.as_secs_f64() * 1_000_000.0);
        last = Extra {
            needs_layout: Some(needs),
            compute: Some(compute),
            widgets: Some(widgets),
            ..Extra::default()
        };
    }
    print_result(name, &mut samples, last);
}

fn layout_extra(grid: &mut Grid) -> Extra {
    let needs = grid.tree.needs_layout(viewport());
    let root = grid.root;
    let compute = grid.tree.compute_layout(root, viewport());
    Extra {
        needs_layout: Some(needs),
        compute: Some(compute),
        widgets: Some(grid.tree.len()),
        ..Extra::default()
    }
}

fn set_leaf_size(grid: &mut Grid, index: usize, size: f32) {
    let id = grid.leaves[index];
    let mut style = grid.tree.style(id).clone();
    style.size = Size {
        width: length(size),
        height: length(size),
    };
    grid.tree.set_style(id, style);
}

fn set_row_padding(grid: &mut Grid, index: usize, padding: f32) {
    let id = grid.rows[index];
    let mut style = grid.tree.style(id).clone();
    style.padding.left = length(padding);
    style.padding.right = length(padding);
    style.padding.top = length(padding);
    style.padding.bottom = length(padding);
    grid.tree.set_style(id, style);
}

fn set_leaf_text(grid: &mut Grid, index: usize) {
    let id = grid.leaves[index];
    grid.tree.set_paint(
        id,
        Paint::Text {
            content: "texto incremental".to_string(),
            font_size: 14.0,
            color: [0.92, 0.92, 0.96, 1.0],
            family: None,
            weight: None,
        },
    );
}

fn run_incremental() {
    bench_prepared(
        "incr_size_1000",
        || {
            let mut grid = build_grid_laid_out(1000, PER_ROW);
            set_leaf_size(&mut grid, 500, 13.0);
            grid
        },
        layout_extra,
    );
    bench_prepared(
        "incr_padding_1000",
        || {
            let mut grid = build_grid_laid_out(1000, PER_ROW);
            set_row_padding(&mut grid, 10, 3.0);
            grid
        },
        layout_extra,
    );
    bench_prepared(
        "incr_border_1000",
        || {
            let mut grid = build_grid_laid_out(1000, PER_ROW);
            let id = grid.leaves[250];
            grid.tree.set_border_width(id, 1.5);
            grid
        },
        layout_extra,
    );
    bench_prepared(
        "incr_text_1000",
        || {
            let mut grid = build_grid_laid_out(1000, PER_ROW);
            set_leaf_text(&mut grid, 250);
            grid
        },
        layout_extra,
    );
    bench_prepared(
        "incr_subtree50_1000",
        || {
            let mut grid = build_grid_laid_out(1000, PER_ROW);
            set_row_padding(&mut grid, 10, 4.0);
            grid
        },
        layout_extra,
    );
}

struct VisualState {
    tree: WidgetTree,
    root: WidgetId,
    node: WidgetId,
    scene: Scene,
    step: u32,
}

fn visual_state() -> VisualState {
    let grid = build_grid_laid_out(1000, PER_ROW);
    let root = grid.root;
    let node = grid.leaves[500];
    let tree = grid.tree;
    VisualState {
        tree,
        root,
        node,
        scene: Scene::new(),
        step: 0,
    }
}

fn visual_extra(state: &mut VisualState) -> Extra {
    let needs = state.tree.needs_layout(viewport());
    let root = state.root;
    let compute = state.tree.compute_layout(root, viewport());
    state.tree.build_scene(&mut state.scene);
    Extra {
        needs_layout: Some(needs),
        compute: Some(compute),
        spans: Some(state.scene.spans().len()),
        widgets: Some(state.tree.len()),
        ..Extra::default()
    }
}

fn run_visual() {
    bench_steady(
        "visual_paint_1000",
        visual_state(),
        |_state: &mut VisualState| {},
        |state: &mut VisualState| {
            state.step = state.step.wrapping_add(1);
            let color = if state.step.is_multiple_of(2) {
                [0.9, 0.2, 0.3, 1.0]
            } else {
                [0.2, 0.3, 0.9, 1.0]
            };
            state.tree.set_paint(state.node, solid(color));
            visual_extra(state)
        },
    );
    bench_steady(
        "visual_radius_1000",
        visual_state(),
        |_state: &mut VisualState| {},
        |state: &mut VisualState| {
            state.step = state.step.wrapping_add(1);
            let radius = if state.step.is_multiple_of(2) {
                8.0
            } else {
                4.0
            };
            state.tree.set_corner_radius(state.node, radius);
            visual_extra(state)
        },
    );
    bench_steady(
        "visual_border_color_1000",
        visual_state(),
        |_state: &mut VisualState| {},
        |state: &mut VisualState| {
            state.step = state.step.wrapping_add(1);
            let color = if state.step.is_multiple_of(2) {
                [1.0, 0.0, 0.0, 1.0]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
            state.tree.set_border_color(state.node, color);
            visual_extra(state)
        },
    );
}

struct ScrollFixture {
    tree: WidgetTree,
    root: WidgetId,
    scroller: WidgetId,
    rows: Vec<WidgetId>,
}

fn build_scroller(rows: usize, height: f32, item_height: f32, indicator: bool) -> ScrollFixture {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let scroller = tree.create_widget(
        Some(root),
        scroller_style(height),
        solid([0.1, 0.1, 0.12, 1.0]),
    );
    tree.set_scroll_policy(scroller, ScrollPolicy::VERTICAL);
    tree.set_scroll_indicator(scroller, indicator);
    let mut ids = Vec::with_capacity(rows);
    for _ in 0..rows {
        ids.push(tree.create_widget(
            Some(scroller),
            scroll_item_style(item_height),
            solid(LEAF_COLOR),
        ));
    }
    tree.compute_layout(root, viewport());
    ScrollFixture {
        tree,
        root,
        scroller,
        rows: ids,
    }
}

fn build_nested_scroller() -> ScrollFixture {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let outer = tree.create_widget(
        Some(root),
        scroller_style(400.0),
        solid([0.1, 0.1, 0.12, 1.0]),
    );
    tree.set_scroll_policy(outer, ScrollPolicy::VERTICAL);
    tree.set_scroll_indicator(outer, false);
    let inner = tree.create_widget(
        Some(outer),
        scroller_style(200.0),
        solid([0.12, 0.14, 0.18, 1.0]),
    );
    tree.set_scroll_policy(inner, ScrollPolicy::VERTICAL);
    tree.set_scroll_indicator(inner, true);
    for _ in 0..300 {
        tree.create_widget(Some(inner), scroll_item_style(18.0), solid(LEAF_COLOR));
    }
    tree.compute_layout(root, viewport());
    ScrollFixture {
        tree,
        root,
        scroller: inner,
        rows: Vec::new(),
    }
}

struct ScrollState {
    tree: WidgetTree,
    scroller: WidgetId,
    scene: Scene,
}

fn scroll_state(fixture: ScrollFixture) -> ScrollState {
    ScrollState {
        tree: fixture.tree,
        scroller: fixture.scroller,
        scene: Scene::new(),
    }
}

fn scroll_extra(state: &mut ScrollState) -> Extra {
    state.tree.build_scene(&mut state.scene);
    Extra {
        offset: Some(state.tree.scroll_offset(state.scroller)),
        max: Some(state.tree.scroll_max(state.scroller)),
        spans: Some(state.scene.spans().len()),
        widgets: Some(state.tree.len()),
        ..Extra::default()
    }
}

fn run_scroll() {
    bench_steady(
        "scroll_1000",
        scroll_state(build_scroller(1000, 400.0, 20.0, false)),
        |state: &mut ScrollState| {
            state.tree.set_scroll_offset(state.scroller, [0.0, 0.0]);
        },
        |state: &mut ScrollState| {
            let _ = state.tree.scroll_by(state.scroller, 0.0, 37.0);
            scroll_extra(state)
        },
    );
    bench_steady(
        "scroll_nested",
        scroll_state(build_nested_scroller()),
        |state: &mut ScrollState| {
            state.tree.set_scroll_offset(state.scroller, [0.0, 0.0]);
        },
        |state: &mut ScrollState| {
            let _ = state.tree.scroll_by(state.scroller, 0.0, 25.0);
            scroll_extra(state)
        },
    );
    bench_prepared(
        "scroll_clamp",
        || {
            let mut fixture = build_scroller(1000, 400.0, 20.0, false);
            let max = fixture.tree.scroll_max(fixture.scroller);
            fixture
                .tree
                .set_scroll_offset(fixture.scroller, [0.0, max[1]]);
            let keep = fixture.rows.len().saturating_sub(100);
            let removed: Vec<WidgetId> = fixture.rows.drain(keep..).collect();
            for id in removed {
                fixture.tree.remove(id);
            }
            fixture
        },
        |fixture: &mut ScrollFixture| {
            let needs = fixture.tree.needs_layout(viewport());
            let root = fixture.root;
            let compute = fixture.tree.compute_layout(root, viewport());
            let _ = fixture.tree.run_post_layout_hooks();
            Extra {
                needs_layout: Some(needs),
                compute: Some(compute),
                offset: Some(fixture.tree.scroll_offset(fixture.scroller)),
                max: Some(fixture.tree.scroll_max(fixture.scroller)),
                widgets: Some(fixture.tree.len()),
                ..Extra::default()
            }
        },
    );
    bench_steady(
        "scroll_indicator",
        scroll_state(build_scroller(1000, 400.0, 20.0, true)),
        |state: &mut ScrollState| {
            state.tree.set_scroll_offset(state.scroller, [0.0, 0.0]);
        },
        |state: &mut ScrollState| {
            let _ = state.tree.scroll_by(state.scroller, 0.0, 21.0);
            scroll_extra(state)
        },
    );
}

struct LifecycleState {
    tree: WidgetTree,
    parent: WidgetId,
}

fn lifecycle_state() -> LifecycleState {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    let parent = tree.create_widget(Some(root), row_style(), Paint::None);
    LifecycleState { tree, parent }
}

struct ListenerState {
    tree: WidgetTree,
    node: WidgetId,
}

fn listener_state() -> ListenerState {
    let mut tree = WidgetTree::new();
    let node = tree.create_widget(None, Style::default(), Paint::None);
    ListenerState { tree, node }
}

struct DestroyState {
    tree: WidgetTree,
    root: WidgetId,
    container: Option<WidgetId>,
}

fn destroy_state() -> DestroyState {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    DestroyState {
        tree,
        root,
        container: None,
    }
}

fn run_lifecycle() {
    bench_steady(
        "lifecycle_mount_remove_1000",
        lifecycle_state(),
        |_state: &mut LifecycleState| {},
        |state: &mut LifecycleState| {
            let mut ids = Vec::with_capacity(1000);
            for _ in 0..1000 {
                ids.push(state.tree.create_widget(
                    Some(state.parent),
                    leaf_style(8.0),
                    solid(LEAF_COLOR),
                ));
            }
            for id in ids {
                state.tree.remove(id);
            }
            Extra {
                widgets: Some(state.tree.len()),
                removed: Some(1000),
                ..Extra::default()
            }
        },
    );
    bench_steady(
        "lifecycle_listeners_1000",
        listener_state(),
        |_state: &mut ListenerState| {},
        |state: &mut ListenerState| {
            let mut ids = Vec::with_capacity(1000);
            for _ in 0..1000 {
                ids.push(
                    state
                        .tree
                        .add_click_listener(state.node, Box::new(|_, _| {})),
                );
            }
            let mut removed = 0;
            for id in ids {
                if state.tree.remove_listener(id) {
                    removed += 1;
                }
            }
            Extra {
                removed: Some(removed),
                widgets: Some(state.tree.len()),
                ..Extra::default()
            }
        },
    );
    bench_steady(
        "lifecycle_destroy_1000",
        destroy_state(),
        |state: &mut DestroyState| {
            if let Some(container) = state.container.take() {
                state.tree.remove(container);
            }
            let root = state.root;
            let container = state
                .tree
                .create_widget(Some(root), column_style(), Paint::None);
            for _ in 0..1000 {
                state
                    .tree
                    .create_widget(Some(container), leaf_style(8.0), solid(LEAF_COLOR));
            }
            state.container = Some(container);
        },
        |state: &mut DestroyState| {
            let before = state.tree.len();
            let container = state.container.take().expect("subárbol preparado");
            state.tree.remove(container);
            Extra {
                removed: Some(before - state.tree.len()),
                widgets: Some(state.tree.len()),
                ..Extra::default()
            }
        },
    );
}

fn make_big_text() -> String {
    let mut text = String::with_capacity(50 * 1024);
    while text.len() < 50 * 1024 {
        text.push_str("El rápido zorro salta sobre el perro perezoso. ");
    }
    text
}

struct FieldState {
    tree: WidgetTree,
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
    FieldState { tree, field }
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

fn run_editing() {
    let big = make_big_text();
    let big_chars = big.chars().count();
    let short_chars = "hola mundo".chars().count();

    bench_steady(
        "edicion_insert_corto",
        field_state(),
        |state: &mut FieldState| {
            state.field.set_value(&mut state.tree, "");
        },
        |state: &mut FieldState| {
            state.field.insert_text(&mut state.tree, "hola mundo");
            Extra {
                caret: Some(state.field.caret()),
                chars: Some(short_chars),
                ..Extra::default()
            }
        },
    );

    bench_steady(
        "edicion_insert_50kb",
        field_state(),
        |state: &mut FieldState| {
            state.field.set_value(&mut state.tree, "");
        },
        |state: &mut FieldState| {
            state.field.insert_text(&mut state.tree, &big);
            Extra {
                caret: Some(state.field.caret()),
                chars: Some(big_chars),
                ..Extra::default()
            }
        },
    );

    let mut caret_state = field_state();
    caret_state.field.set_value(&mut caret_state.tree, &big);
    if let Some(root) = caret_state.tree.root() {
        caret_state.tree.compute_layout(root, viewport());
    }
    bench_steady(
        "edicion_caret",
        caret_state,
        |state: &mut FieldState| {
            state.field.set_caret(&mut state.tree, 0);
        },
        move |state: &mut FieldState| {
            state.field.set_caret(&mut state.tree, big_chars / 2);
            Extra {
                caret: Some(state.field.caret()),
                chars: Some(big_chars),
                ..Extra::default()
            }
        },
    );

    let mut select_state = field_state();
    select_state.field.set_value(&mut select_state.tree, &big);
    if let Some(root) = select_state.tree.root() {
        select_state.tree.compute_layout(root, viewport());
    }
    bench_steady(
        "edicion_select_all",
        select_state,
        |state: &mut FieldState| {
            state.field.set_caret(&mut state.tree, 0);
        },
        |state: &mut FieldState| {
            state.field.select_all(&mut state.tree);
            Extra {
                caret: Some(state.field.caret()),
                chars: Some(big_chars),
                ..Extra::default()
            }
        },
    );

    let kb = "valor programático de prueba ".repeat(40);
    let kb_chars = kb.chars().count();
    bench_steady(
        "edicion_set_value",
        field_state(),
        |_state: &mut FieldState| {},
        |state: &mut FieldState| {
            state.field.set_value(&mut state.tree, &kb);
            Extra {
                caret: Some(state.field.caret()),
                chars: Some(kb_chars),
                ..Extra::default()
            }
        },
    );

    bench_steady(
        "edicion_textarea_auto_wrap",
        area_state(),
        |state: &mut AreaState| {
            state.area.set_value(&mut state.tree, "corto");
        },
        |state: &mut AreaState| {
            state.area.set_value(&mut state.tree, &big);
            let needs = state.tree.needs_layout(viewport());
            let root = state.root;
            let compute = state.tree.compute_layout(root, viewport());
            state.tree.build_scene(&mut state.scene);
            Extra {
                needs_layout: Some(needs),
                compute: Some(compute),
                caret: Some(state.area.caret()),
                chars: Some(big_chars),
                spans: Some(state.scene.spans().len()),
                ..Extra::default()
            }
        },
    );
}

fn main() {
    println!(
        "plataforma | {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    bench_montaje("montaje_100", 100, PER_ROW);
    bench_montaje("montaje_1000", 1000, PER_ROW);
    bench_montaje("montaje_10000", 10_000, PER_ROW);
    run_incremental();
    run_visual();
    run_scroll();
    run_lifecycle();
    run_editing();
}
