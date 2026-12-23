//! Benchmark 2B: API clásica vs [`ui::UiContext`] directo vs builders.
//!
//! ```text
//! cargo run --release -p ui --example bench_2b
//! ```
//!
//! Arnés adaptado de `ui/examples/bench_2a.rs`: WARMUP=3, SAMPLES=15,
//! mediana/p10/p90, allocator global de conteo (System + AtomicUsize),
//! creación del árbol/raíz y `drop` fuera de los cronómetros, layout y
//! dismount en bloques separados del montaje, y asserts de equivalencia
//! estructural (nº de nodos, hijos por padre, Style y Paint por nodo).
//! Como los examples no comparten código, solo se copia lo mínimo del arnés.
//!
//! Por escenario y API se mide:
//!
//! 1. **configuración** (fuera del árbol): `ContainerConfig` para builders,
//!    `Style`/`ContainerProps` (o props del control) para clásica y `UiContext`;
//! 2. **montaje** (`mount_*`/terminales del builder) sobre una raíz creada
//!    FUERA del cronómetro;
//! 3. **primer `compute_layout`**, en su propio bloque;
//! 4. **dismount** (`Scope::dismount`), en su propio bloque.
//!
//! `needs_layout` y `revision` se leen tras el montaje (antes del layout).

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use engine::taffy::prelude::Size;
use engine::taffy::{AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Rect};
use engine::tree::{Border, OverflowContribution, Paint, ScrollPolicy, WidgetId, WidgetTree};
use ui::builders::{
    ContainerBuilder, ContainerConfig, SelectableTextBuilder, TextAreaBuilder, TextBuilder,
    TextFieldBuilder,
};
use ui::compose::{self, ContainerProps, text_paint};
use ui::controls::text_area::{TextAreaProps, mount_text_area};
use ui::controls::text_field::{TextFieldProps, mount_text_field};
use ui::{ContextStore, Scope, UiContext};

const WARMUP: usize = 3;
const SAMPLES: usize = 15;
const CYCLES: usize = 100;
const EDITORS: usize = 50;
const TEXT_SIZE: f32 = 14.0;
const TITLE_SIZE: f32 = 16.0;
const TEXT_COLOR: [f32; 4] = [0.9, 0.9, 0.95, 1.0];
const BACKGROUND: [f32; 4] = [0.12, 0.14, 0.2, 1.0];
const BORDER_COLOR: [f32; 4] = [0.3, 0.35, 0.45, 1.0];

// ---------------------------------------------------------------------------
// Allocator de conteo (mismo esquema que bench_2a).
// ---------------------------------------------------------------------------

struct CountingAllocator;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TRACK_ALLOCATIONS: AtomicBool = AtomicBool::new(false);

// SAFETY: los métodos delegan en `System` sin cambiar el contrato de
// `GlobalAlloc`; los contadores son atómicos sin efectos sobre la memoria.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() && TRACK_ALLOCATIONS.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() && TRACK_ALLOCATIONS.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        new_ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() && TRACK_ALLOCATIONS.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn start_tracking() {
    ALLOCATIONS.store(0, Ordering::Relaxed);
    TRACK_ALLOCATIONS.store(true, Ordering::Relaxed);
}

fn stop_tracking() -> usize {
    TRACK_ALLOCATIONS.store(false, Ordering::Relaxed);
    ALLOCATIONS.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Utilidades de medición.
// ---------------------------------------------------------------------------

fn viewport() -> Size<f32> {
    Size {
        width: 1280.0,
        height: 720.0,
    }
}

fn column_style() -> engine::taffy::Style {
    engine::taffy::Style {
        flex_direction: FlexDirection::Column,
        ..engine::taffy::Style::default()
    }
}

fn item_style() -> engine::taffy::Style {
    engine::taffy::Style {
        flex_direction: FlexDirection::Column,
        size: Size {
            width: Dimension::length(320.0),
            height: Dimension::length(24.0),
        },
        ..engine::taffy::Style::default()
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

#[derive(Clone, Copy)]
struct Timing {
    median: f64,
    p10: f64,
    p90: f64,
}

fn timing_from(mut samples: Vec<f64>) -> Timing {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Timing {
        median: percentile(&samples, 0.5),
        p10: percentile(&samples, 0.1),
        p90: percentile(&samples, 0.9),
    }
}

fn median_usize(values: &[usize]) -> usize {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[sorted.len() / 2]
}

struct Report {
    config: Timing,
    mount: Timing,
    layout: Timing,
    dismount: Timing,
    nodes: usize,
    scopes: usize,
    listeners: usize,
    allocs: usize,
    needs_layout: bool,
    revision: u64,
}

struct Row {
    scenario: String,
    api: &'static str,
    report: Report,
}

// ---------------------------------------------------------------------------
// Fixture y contrato de construcción.
// ---------------------------------------------------------------------------

struct Fixture {
    tree: WidgetTree,
    root: WidgetId,
}

fn fixture() -> Fixture {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    Fixture { tree, root }
}

struct Built {
    scope: Scope,
    listeners: usize,
}

// ---------------------------------------------------------------------------
// Configuraciones equivalentes por API.
// ---------------------------------------------------------------------------

struct TextCfg {
    content: String,
    font_size: f32,
    color: [f32; 4],
}

fn text_cfg(content: impl Into<String>, font_size: f32) -> TextCfg {
    TextCfg {
        content: content.into(),
        font_size,
        color: TEXT_COLOR,
    }
}

// El enum agrupa configuraciones de bench; no se guardan en el árbol y el
// tamaño no afecta a la medición, así que no se encajona el variante grande.
#[allow(clippy::large_enum_variant)]
enum SceneC {
    Container(ContainerProps),
    Text(TextCfg),
}

#[allow(clippy::large_enum_variant)]
enum SceneB {
    Container(ContainerConfig),
    Text(TextCfg),
}

fn mount_text_classic(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId, cfg: TextCfg) {
    let paint = text_paint(String::new(), cfg.font_size, cfg.color);
    let _ = compose::mount_text(
        tree,
        scope,
        Some(parent),
        cfg.content,
        engine::taffy::Style::default(),
        paint,
    );
}

fn mount_text_ctx(ui: &mut UiContext<'_>, cfg: TextCfg) {
    let paint = text_paint(String::new(), cfg.font_size, cfg.color);
    let _ = ui.mount_text(cfg.content, engine::taffy::Style::default(), paint);
}

fn mount_text_builder(ui: &mut UiContext<'_>, cfg: TextCfg) {
    let _ = ui
        .text(cfg.content)
        .font_size(cfg.font_size)
        .color(cfg.color)
        .mount();
}

// ---------------------------------------------------------------------------
// Escenario plano: raíz contenedora + hijos alternados contenedor/texto.
// ---------------------------------------------------------------------------

fn flat_classic_cfg(total: usize) -> Vec<SceneC> {
    (0..total.saturating_sub(1))
        .map(|index| {
            if index.is_multiple_of(2) {
                SceneC::Container(ContainerProps::new(item_style()))
            } else {
                SceneC::Text(text_cfg(format!("fila {index}"), TEXT_SIZE))
            }
        })
        .collect()
}

fn flat_builder_cfg(total: usize) -> Vec<SceneB> {
    (0..total.saturating_sub(1))
        .map(|index| {
            if index.is_multiple_of(2) {
                SceneB::Container(ContainerConfig::column().width(320.0).height(24.0))
            } else {
                SceneB::Text(text_cfg(format!("fila {index}"), TEXT_SIZE))
            }
        })
        .collect()
}

fn mount_flat_classic(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>) -> Built {
    let scope = Scope::new();
    for node in nodes {
        match node {
            SceneC::Container(props) => {
                let _ = compose::mount_container(tree, &scope, Some(root), props);
            }
            SceneC::Text(cfg) => mount_text_classic(tree, &scope, root, cfg),
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_flat_ctx(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for node in nodes {
            match node {
                SceneC::Container(props) => {
                    let _ = cx.mount_container(props);
                }
                SceneC::Text(cfg) => mount_text_ctx(&mut cx, cfg),
            }
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_flat_builder(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneB>) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for node in nodes {
            match node {
                SceneB::Container(cfg) => {
                    let _ = cx.container().config(cfg).mount();
                }
                SceneB::Text(cfg) => mount_text_builder(&mut cx, cfg),
            }
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

// ---------------------------------------------------------------------------
// Escenario anidado: árbol binario balanceado (internos contenedor, hojas texto).
// ---------------------------------------------------------------------------

fn split_budget(budget: usize) -> (usize, usize) {
    debug_assert!(budget > 0);
    if budget == 1 {
        (1, 0)
    } else {
        let first = budget / 2;
        (first, budget - first)
    }
}

fn push_nested_plan(budget: usize, out: &mut Vec<bool>) {
    let (first, second) = split_budget(budget);
    for child_budget in [first, second] {
        if child_budget == 0 {
            continue;
        }
        if child_budget == 1 {
            out.push(false);
        } else {
            out.push(true);
            push_nested_plan(child_budget - 1, out);
        }
    }
}

fn nested_plan(total: usize) -> Vec<bool> {
    let mut plan = Vec::new();
    push_nested_plan(total.saturating_sub(1), &mut plan);
    plan
}

fn nested_classic_cfg(total: usize) -> Vec<SceneC> {
    nested_plan(total)
        .into_iter()
        .enumerate()
        .map(|(index, is_container)| {
            if is_container {
                SceneC::Container(ContainerProps::new(column_style()))
            } else {
                SceneC::Text(text_cfg(format!("hoja {index}"), TEXT_SIZE))
            }
        })
        .collect()
}

fn nested_builder_cfg(total: usize) -> Vec<SceneB> {
    nested_plan(total)
        .into_iter()
        .enumerate()
        .map(|(index, is_container)| {
            if is_container {
                SceneB::Container(ContainerConfig::column())
            } else {
                SceneB::Text(text_cfg(format!("hoja {index}"), TEXT_SIZE))
            }
        })
        .collect()
}

fn mount_nested_classic<I: Iterator<Item = SceneC>>(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    nodes: &mut I,
    budget: usize,
) {
    let (first, second) = split_budget(budget);
    for child_budget in [first, second] {
        if child_budget == 0 {
            continue;
        }
        match nodes.next().expect("plan completo") {
            SceneC::Container(props) => {
                let id = compose::mount_container(tree, scope, Some(parent), props).id();
                mount_nested_classic(tree, scope, id, nodes, child_budget - 1);
            }
            SceneC::Text(cfg) => mount_text_classic(tree, scope, parent, cfg),
        }
    }
}

fn mount_nested_ctx<I: Iterator<Item = SceneC>>(
    ui: &mut UiContext<'_>,
    nodes: &mut I,
    budget: usize,
) {
    let (first, second) = split_budget(budget);
    for child_budget in [first, second] {
        if child_budget == 0 {
            continue;
        }
        match nodes.next().expect("plan completo") {
            SceneC::Container(props) => {
                let id = ui.mount_container(props).id();
                ui.with_parent(id, |child| {
                    mount_nested_ctx(child, nodes, child_budget - 1);
                })
                .expect("padre válido");
            }
            SceneC::Text(cfg) => mount_text_ctx(ui, cfg),
        }
    }
}

fn mount_nested_builder<I: Iterator<Item = SceneB>>(
    ui: &mut UiContext<'_>,
    nodes: &mut I,
    budget: usize,
) {
    let (first, second) = split_budget(budget);
    for child_budget in [first, second] {
        if child_budget == 0 {
            continue;
        }
        match nodes.next().expect("plan completo") {
            SceneB::Container(cfg) => {
                let _ = ui.container().config(cfg).children(|child| {
                    mount_nested_builder(child, nodes, child_budget - 1);
                });
            }
            SceneB::Text(cfg) => mount_text_builder(ui, cfg),
        }
    }
}

fn mount_nested_classic_root(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>) -> Built {
    let scope = Scope::new();
    let budget = nodes.len();
    let mut iter = nodes.into_iter();
    mount_nested_classic(tree, &scope, root, &mut iter, budget);
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_nested_ctx_root(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>) -> Built {
    let scope = Scope::new();
    let budget = nodes.len();
    let mut iter = nodes.into_iter();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        mount_nested_ctx(&mut cx, &mut iter, budget);
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_nested_builder_root(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneB>) -> Built {
    let scope = Scope::new();
    let budget = nodes.len();
    let mut iter = nodes.into_iter();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        mount_nested_builder(&mut cx, &mut iter, budget);
    }
    Built {
        scope,
        listeners: 0,
    }
}

// ---------------------------------------------------------------------------
// Escenario componentes: tarjeta + 2 textos; con/sin listener de click.
// ---------------------------------------------------------------------------

fn comp_classic_cfg(total: usize) -> Vec<SceneC> {
    let cards = total.saturating_sub(1) / 3;
    let mut nodes = Vec::with_capacity(cards * 3);
    for index in 0..cards {
        nodes.push(SceneC::Container(ContainerProps::new(column_style())));
        nodes.push(SceneC::Text(text_cfg(
            format!("header {index}"),
            TITLE_SIZE,
        )));
        nodes.push(SceneC::Text(text_cfg(format!("body {index}"), TEXT_SIZE)));
    }
    nodes
}

fn comp_builder_cfg(total: usize) -> Vec<SceneB> {
    let cards = total.saturating_sub(1) / 3;
    let mut nodes = Vec::with_capacity(cards * 3);
    for index in 0..cards {
        nodes.push(SceneB::Container(ContainerConfig::column()));
        nodes.push(SceneB::Text(text_cfg(
            format!("header {index}"),
            TITLE_SIZE,
        )));
        nodes.push(SceneB::Text(text_cfg(format!("body {index}"), TEXT_SIZE)));
    }
    nodes
}

fn mount_comp_classic(
    tree: &mut WidgetTree,
    root: WidgetId,
    nodes: Vec<SceneC>,
    listeners: bool,
) -> Built {
    let scope = Scope::new();
    let mut iter = nodes.into_iter();
    let mut count = 0;
    while let Some(SceneC::Container(props)) = iter.next() {
        let card = compose::mount_container(tree, &scope, Some(root), props).id();
        for _ in 0..2 {
            match iter.next() {
                Some(SceneC::Text(cfg)) => mount_text_classic(tree, &scope, card, cfg),
                _ => panic!("configuración de tarjeta incompleta"),
            }
        }
        if listeners {
            let listener = tree.add_click_listener(card, Box::new(|_, _| {}));
            let _ = scope.own_listener(listener);
            count += 1;
        }
    }
    Built {
        scope,
        listeners: count,
    }
}

fn mount_comp_ctx(
    tree: &mut WidgetTree,
    root: WidgetId,
    nodes: Vec<SceneC>,
    listeners: bool,
) -> Built {
    let scope = Scope::new();
    let mut iter = nodes.into_iter();
    let mut count = 0;
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        while let Some(SceneC::Container(props)) = iter.next() {
            let card = cx.mount_container(props).id();
            if listeners && cx.listen_click(card, Box::new(|_, _| {})).is_some() {
                count += 1;
            }
            cx.with_parent(card, |child| {
                for _ in 0..2 {
                    match iter.next() {
                        Some(SceneC::Text(cfg)) => mount_text_ctx(child, cfg),
                        _ => panic!("configuración de tarjeta incompleta"),
                    }
                }
            })
            .expect("padre válido");
        }
    }
    Built {
        scope,
        listeners: count,
    }
}

fn mount_comp_builder(
    tree: &mut WidgetTree,
    root: WidgetId,
    nodes: Vec<SceneB>,
    listeners: bool,
) -> Built {
    let scope = Scope::new();
    let mut iter = nodes.into_iter();
    let mut count = 0;
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        while let Some(SceneB::Container(cfg)) = iter.next() {
            let mut builder = cx.container().config(cfg);
            if listeners {
                builder = builder.on_click(Box::new(|_, _| {}));
                count += 1;
            }
            let _ = builder.children(|child| {
                for _ in 0..2 {
                    match iter.next() {
                        Some(SceneB::Text(cfg)) => mount_text_builder(child, cfg),
                        _ => panic!("configuración de tarjeta incompleta"),
                    }
                }
            });
        }
    }
    Built {
        scope,
        listeners: count,
    }
}

// ---------------------------------------------------------------------------
// Escenario editores: TextField + TextArea × EDITORS con ContextStore.
// ---------------------------------------------------------------------------

enum EditorC {
    Field(TextFieldProps),
    Area(TextAreaProps),
}

fn editors_cfg(_total: usize) -> Vec<EditorC> {
    let mut nodes = Vec::with_capacity(EDITORS * 2);
    for _ in 0..EDITORS {
        let field = TextFieldProps {
            placeholder: String::from("Campo"),
            ..TextFieldProps::default()
        };
        nodes.push(EditorC::Field(field));
        let mut area = TextAreaProps::new("");
        area.placeholder = String::from("Área");
        nodes.push(EditorC::Area(area));
    }
    nodes
}

fn mount_editors_classic(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<EditorC>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    for node in nodes {
        match node {
            EditorC::Field(props) => {
                let _ = mount_text_field(tree, &scope, &store, Some(root), props);
            }
            EditorC::Area(props) => {
                let _ = mount_text_area(tree, &scope, &store, Some(root), props);
            }
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_editors_ctx(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<EditorC>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        let parent = cx.parent();
        for node in nodes {
            match node {
                EditorC::Field(props) => {
                    let _ = mount_text_field(cx.tree_mut(), &scope, &store, Some(parent), props);
                }
                EditorC::Area(props) => {
                    let _ = mount_text_area(cx.tree_mut(), &scope, &store, Some(parent), props);
                }
            }
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_editors_builder(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<EditorC>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        for node in nodes {
            match node {
                EditorC::Field(props) => {
                    let _ = cx
                        .text_field()
                        .placeholder(props.placeholder)
                        .value(props.initial_value)
                        .mount();
                }
                EditorC::Area(props) => {
                    let _ = cx
                        .text_area()
                        .placeholder(props.placeholder)
                        .value(props.initial_value)
                        .mount();
                }
            }
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

// ---------------------------------------------------------------------------
// Escenario configuración compleja (~15 propiedades) ×1000.
// ---------------------------------------------------------------------------

struct ComplexC {
    props: ContainerProps,
    indicator: bool,
    contribution: OverflowContribution,
}

fn complex_classic_cfg() -> ComplexC {
    let style = engine::taffy::Style {
        flex_direction: FlexDirection::Column,
        padding: Rect::length(12.0),
        margin: Rect::length(6.0),
        gap: Size {
            width: LengthPercentage::length(8.0),
            height: LengthPercentage::length(8.0),
        },
        size: Size {
            width: Dimension::length(320.0),
            height: Dimension::length(240.0),
        },
        border: Rect::length(2.0),
        align_items: AlignItems::CENTER,
        justify_content: JustifyContent::FLEX_START,
        ..engine::taffy::Style::default()
    };
    let props = ContainerProps {
        style,
        paint: Paint::Solid { color: BACKGROUND },
        corner_radius: 8.0,
        border: Some(Border {
            width: 2.0,
            color: BORDER_COLOR,
        }),
        children: Vec::new(),
        scroll: Some(ScrollPolicy::BOTH),
    };
    ComplexC {
        props,
        indicator: false,
        contribution: OverflowContribution::Exclude,
    }
}

fn complex_builder_cfg() -> ContainerConfig {
    ContainerConfig::column()
        .padding(12.0)
        .margin(6.0)
        .gap(8.0)
        .width(320.0)
        .height(240.0)
        .border(2.0, BORDER_COLOR)
        .radius(8.0)
        .background(BACKGROUND)
        .scroll_policy(ScrollPolicy::BOTH)
        .scroll_indicator(false)
        .overflow_contribution(OverflowContribution::Exclude)
        .align_items(AlignItems::CENTER)
        .justify_content(JustifyContent::FLEX_START)
}

fn complex_classic_nodes(total: usize) -> Vec<ComplexC> {
    (0..total).map(|_| complex_classic_cfg()).collect()
}

fn complex_builder_nodes(total: usize) -> Vec<ContainerConfig> {
    (0..total).map(|_| complex_builder_cfg()).collect()
}

fn mount_complex_classic(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<ComplexC>) -> Built {
    let scope = Scope::new();
    for node in nodes {
        let id = compose::mount_container(tree, &scope, Some(root), node.props).id();
        tree.set_scroll_indicator(id, node.indicator);
        tree.set_overflow_contribution(id, node.contribution);
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_complex_ctx(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<ComplexC>) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for node in nodes {
            let id = cx.mount_container(node.props).id();
            cx.tree_mut().set_scroll_indicator(id, node.indicator);
            cx.tree_mut()
                .set_overflow_contribution(id, node.contribution);
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_complex_builder(
    tree: &mut WidgetTree,
    root: WidgetId,
    nodes: Vec<ContainerConfig>,
) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for cfg in nodes {
            let _ = cx.container().config(cfg).mount();
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

// ---------------------------------------------------------------------------
// Escenario ciclos: tarjeta + 2 textos montada/layouteada/desmontada ×100.
// ---------------------------------------------------------------------------

fn cycle_classic_cfg(_total: usize) -> Vec<SceneC> {
    vec![
        SceneC::Container(ContainerProps::new(column_style())),
        SceneC::Text(text_cfg("ciclo", TEXT_SIZE)),
        SceneC::Text(text_cfg("ciclo", TEXT_SIZE)),
    ]
}

fn cycle_builder_cfg(_total: usize) -> Vec<SceneB> {
    vec![
        SceneB::Container(ContainerConfig::column()),
        SceneB::Text(text_cfg("ciclo", TEXT_SIZE)),
        SceneB::Text(text_cfg("ciclo", TEXT_SIZE)),
    ]
}

fn mount_cycle_classic(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>) -> Built {
    let scope = Scope::new();
    let mut iter = nodes.into_iter();
    let card = match iter.next() {
        Some(SceneC::Container(props)) => {
            compose::mount_container(tree, &scope, Some(root), props).id()
        }
        _ => panic!("ciclo sin tarjeta"),
    };
    for node in iter {
        match node {
            SceneC::Text(cfg) => mount_text_classic(tree, &scope, card, cfg),
            SceneC::Container(_) => panic!("ciclo con contenedor extra"),
        }
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_cycle_ctx(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>) -> Built {
    let scope = Scope::new();
    let mut iter = nodes.into_iter();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        let card = match iter.next() {
            Some(SceneC::Container(props)) => cx.mount_container(props).id(),
            _ => panic!("ciclo sin tarjeta"),
        };
        cx.with_parent(card, |child| {
            for node in iter {
                match node {
                    SceneC::Text(cfg) => mount_text_ctx(child, cfg),
                    SceneC::Container(_) => panic!("ciclo con contenedor extra"),
                }
            }
        })
        .expect("padre válido");
    }
    Built {
        scope,
        listeners: 0,
    }
}

fn mount_cycle_builder(tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneB>) -> Built {
    let scope = Scope::new();
    let mut iter = nodes.into_iter();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        let card = match iter.next() {
            Some(SceneB::Container(cfg)) => cfg,
            _ => panic!("ciclo sin tarjeta"),
        };
        let _ = cx.container().config(card).children(|child| {
            for node in iter {
                match node {
                    SceneB::Text(cfg) => mount_text_builder(child, cfg),
                    SceneB::Container(_) => panic!("ciclo con contenedor extra"),
                }
            }
        });
    }
    Built {
        scope,
        listeners: 0,
    }
}

// ---------------------------------------------------------------------------
// Validación de equivalencia estructural (misma que bench_2a + Style/Paint).
// ---------------------------------------------------------------------------

fn assert_same_tree(a_tree: &WidgetTree, a_id: WidgetId, b_tree: &WidgetTree, b_id: WidgetId) {
    let a_children = a_tree.children(a_id);
    let b_children = b_tree.children(b_id);
    assert_eq!(
        a_children.len(),
        b_children.len(),
        "mismo número de hijos por padre"
    );
    assert_eq!(a_tree.style(a_id), b_tree.style(b_id), "mismo Style");
    assert_eq!(a_tree.paint(a_id), b_tree.paint(b_id), "mismo Paint");
    for (a_child, b_child) in a_children.iter().zip(b_children.iter()) {
        assert_same_tree(a_tree, *a_child, b_tree, *b_child);
    }
}

fn assert_same_fixture(a: &Fixture, b: &Fixture) {
    assert_eq!(a.tree.len(), b.tree.len(), "mismo total de nodos");
    assert_eq!(
        a.tree.stats().reachable,
        b.tree.stats().reachable,
        "mismos nodos alcanzables"
    );
    assert_eq!(
        a.tree.stats().detached,
        b.tree.stats().detached,
        "sin diferencias de nodos detached"
    );
    assert_same_tree(&a.tree, a.root, &b.tree, b.root);
    assert_eq!(
        a.tree.needs_layout(viewport()),
        b.tree.needs_layout(viewport()),
        "mismo estado de layout pendiente"
    );
}

fn assert_trio(a: &Fixture, b: &Fixture, c: &Fixture) {
    assert_same_fixture(a, b);
    assert_same_fixture(a, c);
}

fn assert_built_equal(a: &Built, b: &Built) {
    assert_eq!(a.listeners, b.listeners, "mismos listeners");
}

fn validate_flat(total: usize) {
    let mut a = fixture();
    let ba = mount_flat_classic(&mut a.tree, a.root, flat_classic_cfg(total));
    let mut b = fixture();
    let bb = mount_flat_ctx(&mut b.tree, b.root, flat_classic_cfg(total));
    let mut c = fixture();
    let bc = mount_flat_builder(&mut c.tree, c.root, flat_builder_cfg(total));
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
}

fn validate_nested(total: usize) {
    let mut a = fixture();
    let ba = mount_nested_classic_root(&mut a.tree, a.root, nested_classic_cfg(total));
    let mut b = fixture();
    let bb = mount_nested_ctx_root(&mut b.tree, b.root, nested_classic_cfg(total));
    let mut c = fixture();
    let bc = mount_nested_builder_root(&mut c.tree, c.root, nested_builder_cfg(total));
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
}

fn validate_comp(total: usize) {
    let mut a = fixture();
    let ba = mount_comp_classic(&mut a.tree, a.root, comp_classic_cfg(total), false);
    let mut b = fixture();
    let bb = mount_comp_ctx(&mut b.tree, b.root, comp_classic_cfg(total), false);
    let mut c = fixture();
    let bc = mount_comp_builder(&mut c.tree, c.root, comp_builder_cfg(total), false);
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
}

fn validate_listeners(total: usize) {
    let mut a = fixture();
    let ba = mount_comp_classic(&mut a.tree, a.root, comp_classic_cfg(total), true);
    let mut b = fixture();
    let bb = mount_comp_ctx(&mut b.tree, b.root, comp_classic_cfg(total), true);
    let mut c = fixture();
    let bc = mount_comp_builder(&mut c.tree, c.root, comp_builder_cfg(total), true);
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
    assert!(ba.listeners > 0, "el escenario debe registrar listeners");
}

fn validate_editors() {
    let mut a = fixture();
    let ba = mount_editors_classic(&mut a.tree, a.root, editors_cfg(EDITORS));
    let mut b = fixture();
    let bb = mount_editors_ctx(&mut b.tree, b.root, editors_cfg(EDITORS));
    let mut c = fixture();
    let bc = mount_editors_builder(&mut c.tree, c.root, editors_cfg(EDITORS));
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
}

fn validate_complex(total: usize) {
    let mut a = fixture();
    let ba = mount_complex_classic(&mut a.tree, a.root, complex_classic_nodes(total));
    let mut b = fixture();
    let bb = mount_complex_ctx(&mut b.tree, b.root, complex_classic_nodes(total));
    let mut c = fixture();
    let bc = mount_complex_builder(&mut c.tree, c.root, complex_builder_nodes(total));
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
    assert_eq!(
        a.tree.scroll_indicator(a.tree.children(a.root)[0]),
        Some(false),
        "indicador aplicado en clásica"
    );
}

fn validate_cycles() {
    let mut a = fixture();
    let ba = mount_cycle_classic(&mut a.tree, a.root, cycle_classic_cfg(3));
    let mut b = fixture();
    let bb = mount_cycle_ctx(&mut b.tree, b.root, cycle_classic_cfg(3));
    let mut c = fixture();
    let bc = mount_cycle_builder(&mut c.tree, c.root, cycle_builder_cfg(3));
    assert_trio(&a, &b, &c);
    assert_built_equal(&ba, &bb);
    assert_built_equal(&ba, &bc);
}

// ---------------------------------------------------------------------------
// Medición.
// ---------------------------------------------------------------------------

fn measure<C>(
    total: usize,
    make: impl Fn(usize) -> C,
    mount: impl Fn(&mut WidgetTree, WidgetId, C) -> Built,
) -> Report {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let configs = make(total);
        let mut built = mount(&mut tree, root, configs);
        let _ = tree.compute_layout(root, viewport());
        built.scope.dismount(&mut tree);
        assert_eq!(tree.len(), 1, "warmup: el árbol vuelve al baseline");
    }

    let mut config_samples = Vec::with_capacity(SAMPLES);
    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);
    let mut alloc_samples = Vec::with_capacity(SAMPLES);
    let mut nodes = 0;
    let mut listeners = 0;
    let mut needs_layout = false;
    let mut revision = 0;

    for _ in 0..SAMPLES {
        let clock = Instant::now();
        let configs = black_box(make(total));
        config_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        drop(configs);

        let Fixture { mut tree, root } = fixture();
        let configs = make(total);

        start_tracking();
        let clock = Instant::now();
        let mut built = mount(&mut tree, root, configs);
        let mount_elapsed = clock.elapsed();
        let allocs = stop_tracking();
        mount_samples.push(mount_elapsed.as_secs_f64() * 1_000_000.0);
        alloc_samples.push(allocs);

        nodes = tree.len();
        listeners = built.listeners;
        needs_layout = tree.needs_layout(viewport());
        revision = tree.revision();

        let clock = Instant::now();
        let computed = tree.compute_layout(root, viewport());
        layout_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        assert!(computed, "compute_layout debía correr");

        let clock = Instant::now();
        built.scope.dismount(&mut tree);
        dismount_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        assert_eq!(tree.len(), 1, "dismount: el árbol vuelve al baseline");
        assert_eq!(tree.stats().detached, 0, "sin nodos colgados");
    }

    Report {
        config: timing_from(config_samples),
        mount: timing_from(mount_samples),
        layout: timing_from(layout_samples),
        dismount: timing_from(dismount_samples),
        nodes,
        scopes: 1,
        listeners,
        allocs: median_usize(&alloc_samples),
        needs_layout,
        revision,
    }
}

struct CycleTotals {
    config: f64,
    mount: f64,
    layout: f64,
    dismount: f64,
    allocs: usize,
    nodes: usize,
    needs_layout: bool,
    revision: u64,
}

fn run_cycles<C>(
    tree: &mut WidgetTree,
    root: WidgetId,
    total: usize,
    make: &impl Fn(usize) -> C,
    mount: &impl Fn(&mut WidgetTree, WidgetId, C) -> Built,
) -> CycleTotals {
    let mut totals = CycleTotals {
        config: 0.0,
        mount: 0.0,
        layout: 0.0,
        dismount: 0.0,
        allocs: 0,
        nodes: 0,
        needs_layout: false,
        revision: 0,
    };
    for _ in 0..CYCLES {
        let clock = Instant::now();
        let configs = make(total);
        totals.config += clock.elapsed().as_secs_f64() * 1_000_000.0;

        start_tracking();
        let clock = Instant::now();
        let mut built = mount(tree, root, configs);
        totals.mount += clock.elapsed().as_secs_f64() * 1_000_000.0;
        totals.allocs += stop_tracking();

        totals.nodes = tree.len();
        totals.needs_layout = tree.needs_layout(viewport());
        totals.revision = tree.revision();

        let clock = Instant::now();
        let _ = tree.compute_layout(root, viewport());
        totals.layout += clock.elapsed().as_secs_f64() * 1_000_000.0;

        let clock = Instant::now();
        built.scope.dismount(tree);
        totals.dismount += clock.elapsed().as_secs_f64() * 1_000_000.0;
        assert_eq!(tree.len(), 1, "cada ciclo vuelve al baseline");
    }
    totals
}

fn measure_cycles<C>(
    total: usize,
    make: impl Fn(usize) -> C,
    mount: impl Fn(&mut WidgetTree, WidgetId, C) -> Built,
) -> Report {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let _ = run_cycles(&mut tree, root, total, &make, &mount);
    }

    let mut config_samples = Vec::with_capacity(SAMPLES);
    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);
    let mut alloc_samples = Vec::with_capacity(SAMPLES);
    let mut nodes = 0;
    let mut needs_layout = false;
    let mut revision = 0;

    for _ in 0..SAMPLES {
        let Fixture { mut tree, root } = fixture();
        let totals = run_cycles(&mut tree, root, total, &make, &mount);
        let cycles = CYCLES as f64;
        config_samples.push(totals.config / cycles);
        mount_samples.push(totals.mount / cycles);
        layout_samples.push(totals.layout / cycles);
        dismount_samples.push(totals.dismount / cycles);
        alloc_samples.push((totals.allocs as f64 / cycles).round() as usize);
        nodes = totals.nodes;
        needs_layout = totals.needs_layout;
        revision = totals.revision;
    }

    Report {
        config: timing_from(config_samples),
        mount: timing_from(mount_samples),
        layout: timing_from(layout_samples),
        dismount: timing_from(dismount_samples),
        nodes,
        scopes: 1,
        listeners: 0,
        allocs: median_usize(&alloc_samples),
        needs_layout,
        revision,
    }
}

// ---------------------------------------------------------------------------
// Salida.
// ---------------------------------------------------------------------------

fn run_flat(rows: &mut Vec<Row>, total: usize) {
    validate_flat(total);
    let scenario = format!("flat_{total}");
    rows.push(Row {
        scenario: scenario.clone(),
        api: "clasica",
        report: measure(total, flat_classic_cfg, mount_flat_classic),
    });
    rows.push(Row {
        scenario: scenario.clone(),
        api: "UiContext",
        report: measure(total, flat_classic_cfg, mount_flat_ctx),
    });
    rows.push(Row {
        scenario,
        api: "builders",
        report: measure(total, flat_builder_cfg, mount_flat_builder),
    });
}

fn run_nested(rows: &mut Vec<Row>, total: usize) {
    validate_nested(total);
    let scenario = format!("nested_{total}");
    let make_c = nested_classic_cfg;
    let make_b = nested_builder_cfg;
    rows.push(Row {
        scenario: scenario.clone(),
        api: "clasica",
        report: measure(total, make_c, mount_nested_classic_root),
    });
    rows.push(Row {
        scenario: scenario.clone(),
        api: "UiContext",
        report: measure(total, make_c, mount_nested_ctx_root),
    });
    rows.push(Row {
        scenario,
        api: "builders",
        report: measure(total, make_b, mount_nested_builder_root),
    });
}

fn run_comp(rows: &mut Vec<Row>, total: usize, listeners: bool) {
    let scenario = if listeners {
        format!("listeners_{total}")
    } else {
        format!("comp_{total}")
    };
    if listeners {
        validate_listeners(total);
    } else {
        validate_comp(total);
    }
    let make_c = comp_classic_cfg;
    let make_b = comp_builder_cfg;
    let mount_c = move |tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>| {
        mount_comp_classic(tree, root, nodes, listeners)
    };
    let mount_x = move |tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneC>| {
        mount_comp_ctx(tree, root, nodes, listeners)
    };
    let mount_b = move |tree: &mut WidgetTree, root: WidgetId, nodes: Vec<SceneB>| {
        mount_comp_builder(tree, root, nodes, listeners)
    };
    rows.push(Row {
        scenario: scenario.clone(),
        api: "clasica",
        report: measure(total, make_c, mount_c),
    });
    rows.push(Row {
        scenario: scenario.clone(),
        api: "UiContext",
        report: measure(total, make_c, mount_x),
    });
    rows.push(Row {
        scenario,
        api: "builders",
        report: measure(total, make_b, mount_b),
    });
}

fn run_editors(rows: &mut Vec<Row>) {
    validate_editors();
    rows.push(Row {
        scenario: "editors_50x2".to_string(),
        api: "clasica",
        report: measure(EDITORS, editors_cfg, mount_editors_classic),
    });
    rows.push(Row {
        scenario: "editors_50x2".to_string(),
        api: "UiContext",
        report: measure(EDITORS, editors_cfg, mount_editors_ctx),
    });
    rows.push(Row {
        scenario: "editors_50x2".to_string(),
        api: "builders",
        report: measure(EDITORS, editors_cfg, mount_editors_builder),
    });
}

fn run_complex(rows: &mut Vec<Row>, total: usize) {
    validate_complex(total);
    let scenario = format!("config_15x{total}");
    rows.push(Row {
        scenario: scenario.clone(),
        api: "clasica",
        report: measure(total, complex_classic_nodes, mount_complex_classic),
    });
    rows.push(Row {
        scenario: scenario.clone(),
        api: "UiContext",
        report: measure(total, complex_classic_nodes, mount_complex_ctx),
    });
    rows.push(Row {
        scenario,
        api: "builders",
        report: measure(total, complex_builder_nodes, mount_complex_builder),
    });
}

fn run_cycle_scenario(rows: &mut Vec<Row>) {
    validate_cycles();
    rows.push(Row {
        scenario: format!("ciclos_x{CYCLES}"),
        api: "clasica",
        report: measure_cycles(3, cycle_classic_cfg, mount_cycle_classic),
    });
    rows.push(Row {
        scenario: format!("ciclos_x{CYCLES}"),
        api: "UiContext",
        report: measure_cycles(3, cycle_classic_cfg, mount_cycle_ctx),
    });
    rows.push(Row {
        scenario: format!("ciclos_x{CYCLES}"),
        api: "builders",
        report: measure_cycles(3, cycle_builder_cfg, mount_cycle_builder),
    });
}

fn print_table(rows: &[Row]) {
    println!(
        "escenario | api | cfg_med | mount_med | mount_p10 | mount_p90 | layout_med | layout_p10 | layout_p90 | dismount_med | dismount_p10 | dismount_p90 | nodos | scopes | listeners | allocs | needs_layout | revision"
    );
    for row in rows {
        let report = &row.report;
        println!(
            "{} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} | {} | {} | {} | {}",
            row.scenario,
            row.api,
            report.config.median,
            report.mount.median,
            report.mount.p10,
            report.mount.p90,
            report.layout.median,
            report.layout.p10,
            report.layout.p90,
            report.dismount.median,
            report.dismount.p10,
            report.dismount.p90,
            report.nodes,
            report.scopes,
            report.listeners,
            report.allocs,
            report.needs_layout,
            report.revision,
        );
    }
}

fn percent_overhead(classic: f64, other: f64) -> f64 {
    if classic > 0.0 {
        (other - classic) / classic * 100.0
    } else {
        0.0
    }
}

fn print_overhead(rows: &[Row]) {
    println!("\noverhead vs clasica (%):");
    println!(
        "escenario | ctx_mount_% | bld_mount_% | ctx_layout_% | bld_layout_% | ctx_dismount_% | bld_dismount_% | ctx_allocs_% | bld_allocs_%"
    );
    for triple in rows.chunks(3) {
        if let [classic, ctx, builder] = triple {
            println!(
                "{} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2}",
                classic.scenario,
                percent_overhead(classic.report.mount.median, ctx.report.mount.median),
                percent_overhead(classic.report.mount.median, builder.report.mount.median),
                percent_overhead(classic.report.layout.median, ctx.report.layout.median),
                percent_overhead(classic.report.layout.median, builder.report.layout.median),
                percent_overhead(classic.report.dismount.median, ctx.report.dismount.median),
                percent_overhead(
                    classic.report.dismount.median,
                    builder.report.dismount.median,
                ),
                percent_overhead(classic.report.allocs as f64, ctx.report.allocs as f64),
                percent_overhead(classic.report.allocs as f64, builder.report.allocs as f64),
            );
        }
    }
}

fn print_sizes() {
    println!(
        "\nsize_of bytes: ContainerConfig={} ContainerBuilder={} TextBuilder={} TextFieldBuilder={} TextAreaBuilder={} SelectableTextBuilder={}",
        std::mem::size_of::<ContainerConfig>(),
        std::mem::size_of::<ContainerBuilder<'static, 'static>>(),
        std::mem::size_of::<TextBuilder<'static, 'static>>(),
        std::mem::size_of::<TextFieldBuilder<'static, 'static>>(),
        std::mem::size_of::<TextAreaBuilder<'static, 'static>>(),
        std::mem::size_of::<SelectableTextBuilder<'static, 'static>>(),
    );
}

fn run_benchmark() {
    println!(
        "plataforma | {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!(
        "WARMUP={WARMUP} SAMPLES={SAMPLES} CYCLES={CYCLES}; tiempos en µs (mediana/p10/p90); allocs = asignaciones del bloque de montaje"
    );

    let mut rows = Vec::new();
    for total in [100_usize, 1_000, 10_000] {
        run_flat(&mut rows, total);
        run_nested(&mut rows, total);
    }
    run_comp(&mut rows, 100, false);
    run_comp(&mut rows, 1_000, false);
    run_comp(&mut rows, 100, true);
    run_comp(&mut rows, 1_000, true);
    run_editors(&mut rows);
    run_complex(&mut rows, 1_000);
    run_cycle_scenario(&mut rows);

    print_table(&rows);
    print_overhead(&rows);
    print_sizes();
}

/// Smoke del example: UNA construcción por escenario con n=100 (no corre el
/// bench completo) y los asserts de equivalencia de las tres APIs.
#[cfg(test)]
fn smoke() {
    validate_flat(100);
    validate_nested(100);
    validate_comp(100);
    validate_listeners(100);
    validate_editors();
    validate_complex(100);
    validate_cycles();
}

fn main() {
    run_benchmark();
}

/// Entrada de test del example: `cargo test --release -p ui --example bench_2b`.
#[cfg(test)]
mod tests {
    #[test]
    fn bench_2b_smoke() {
        super::smoke();
    }
}
