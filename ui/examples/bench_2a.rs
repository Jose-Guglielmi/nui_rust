//! Benchmark 2A: montaje con la API clásica vs [`ui::UiContext`].
//!
//! ```text
//! cargo run --release -p ui --example bench_2a
//! ```
//!
//! No usa GPU ni ventana: construye [`WidgetTree`]s headless y mide con
//! [`std::time::Instant`]. Cada escenario hace [`WARMUP`] iteraciones de
//! calentamiento y toma [`SAMPLES`] muestras. El calentamiento construye,
//! layoutea y desmonta el mismo árbol para absorber el arranque de fontique
//! (escaneo de fuentes del proceso vía `OnceLock`) y del asignador; el shaping
//! de texto es por `WidgetTree`, así que cada muestra nueva paga su shaping en
//! el cronómetro de layout (nunca en el de montaje).
//!
//! Por cada escenario y API se mide, en bloques separados:
//!
//! 1. **montaje**: las llamadas de composición (`mount_*`) sobre una raíz
//!    creada FUERA del cronómetro;
//! 2. **primer `compute_layout`**: fuera del cronómetro de montaje, en su
//!    propio bloque;
//! 3. **desmontaje**: `Scope::dismount` sobre el scope del montaje, en su
//!    propio bloque.
//!
//! La creación del `WidgetTree`, la raíz y el `drop` quedan fuera de todos los
//! cronómetros. Los árboles de ambas APIs se validan con `assert` (mismo total
//! de nodos, mismos alcanzables y mismos hijos por padre).
//!
//! La columna `allocs` cuenta asignaciones del bloque de montaje con un
//! allocator global propio (`std::alloc::System` + contadores atómicos), sin
//! dependencias nuevas. En un benchmark headless de un solo hilo es una medida
//! determinista; no pretende ser exacta en presencia de otros hilos.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use engine::taffy::prelude::{Size, length};
use engine::taffy::{FlexDirection, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::compose::{self, ContainerProps, text_paint};
use ui::{Scope, UiContext};

const WARMUP: usize = 3;
const SAMPLES: usize = 15;
const CYCLES: usize = 100;
const TEXT_SIZE: f32 = 14.0;
const TITLE_SIZE: f32 = 16.0;
const TEXT_COLOR: [f32; 4] = [0.9, 0.9, 0.95, 1.0];

// ---------------------------------------------------------------------------
// Allocator de conteo (solo en este example; no se añaden dependencias).
// ---------------------------------------------------------------------------

/// Allocator que delega en `System` y cuenta asignaciones mientras
/// [`TRACK_ALLOCATIONS`] está activo.
struct CountingAllocator;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TRACK_ALLOCATIONS: AtomicBool = AtomicBool::new(false);

// SAFETY: los métodos delegan en `System` sin cambiar el contrato de
// `GlobalAlloc`; los contadores son operaciones atómicas sin efectos sobre la
// memoria.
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

fn column_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        ..Style::default()
    }
}

fn item_style() -> Style {
    Style {
        size: Size {
            width: length(320.0),
            height: length(24.0),
        },
        flex_shrink: 0.0,
        ..Style::default()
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
    mount: Timing,
    layout: Timing,
    dismount: Timing,
    nodes: usize,
    scopes: usize,
    listeners: usize,
    allocs: Option<usize>,
}

struct Row {
    scenario: String,
    api: &'static str,
    report: Report,
}

// ---------------------------------------------------------------------------
// Fixture y contrato de construcción.
// ---------------------------------------------------------------------------

/// Árbol vacío + raíz. Se crea FUERA de los cronómetros.
struct Fixture {
    tree: WidgetTree,
    root: WidgetId,
}

fn fixture() -> Fixture {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, column_style(), Paint::None);
    Fixture { tree, root }
}

/// Resultado de una función de montaje.
struct Built {
    scope: Scope,
    listeners: usize,
    scopes: usize,
}

fn mount_text_classic(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    content: String,
    size: f32,
) {
    let paint = text_paint(content.clone(), size, TEXT_COLOR);
    let _ = compose::mount_text(tree, scope, Some(parent), content, Style::default(), paint);
}

fn mount_text_ctx(ui: &mut UiContext<'_>, content: String, size: f32) {
    let paint = text_paint(content.clone(), size, TEXT_COLOR);
    let _ = ui.mount_text(content, Style::default(), paint);
}

fn mount_container_classic(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    style: Style,
) -> WidgetId {
    compose::mount_container(tree, scope, Some(parent), ContainerProps::new(style)).id()
}

fn mount_container_ctx(ui: &mut UiContext<'_>, style: Style) -> WidgetId {
    ui.mount_container(ContainerProps::new(style)).id()
}

// ---------------------------------------------------------------------------
// Escenario plano: raíz contenedora + hijos alternados contenedor/texto.
// ---------------------------------------------------------------------------

fn build_flat_classic(tree: &mut WidgetTree, root: WidgetId, total: usize) -> Built {
    let scope = Scope::new();
    for index in 0..total.saturating_sub(1) {
        if index.is_multiple_of(2) {
            let _ = mount_container_classic(tree, &scope, root, item_style());
        } else {
            mount_text_classic(tree, &scope, root, format!("fila {index}"), TEXT_SIZE);
        }
    }
    Built {
        scope,
        listeners: 0,
        scopes: 1,
    }
}

fn build_flat_ctx(tree: &mut WidgetTree, root: WidgetId, total: usize) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for index in 0..total.saturating_sub(1) {
            if index.is_multiple_of(2) {
                let _ = mount_container_ctx(&mut cx, item_style());
            } else {
                mount_text_ctx(&mut cx, format!("fila {index}"), TEXT_SIZE);
            }
        }
    }
    Built {
        scope,
        listeners: 0,
        scopes: 1,
    }
}

// ---------------------------------------------------------------------------
// Escenario anidado: 9 contenedores (raíz incluida) + hojas en el fondo.
// ---------------------------------------------------------------------------

fn build_nested_classic(tree: &mut WidgetTree, root: WidgetId, total: usize) -> Built {
    let scope = Scope::new();
    let containers = 9.min(total.max(1));
    let mut parent = root;
    for _ in 1..containers {
        parent = mount_container_classic(tree, &scope, parent, column_style());
    }
    for index in 0..total.saturating_sub(containers) {
        mount_text_classic(tree, &scope, parent, format!("hoja {index}"), TEXT_SIZE);
    }
    Built {
        scope,
        listeners: 0,
        scopes: 1,
    }
}

fn nested_ctx(ui: &mut UiContext<'_>, depth: usize, leaves: usize) {
    if depth == 0 {
        for index in 0..leaves {
            mount_text_ctx(ui, format!("hoja {index}"), TEXT_SIZE);
        }
        return;
    }
    let _ = ui
        .mount_container_with(ContainerProps::new(column_style()), |child| {
            nested_ctx(child, depth - 1, leaves);
        })
        .expect("contenedor anidado válido");
}

fn build_nested_ctx(tree: &mut WidgetTree, root: WidgetId, total: usize) -> Built {
    let scope = Scope::new();
    let containers = 9.min(total.max(1));
    let leaves = total.saturating_sub(containers);
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        nested_ctx(&mut cx, containers - 1, leaves);
    }
    Built {
        scope,
        listeners: 0,
        scopes: 1,
    }
}

// ---------------------------------------------------------------------------
// Escenario de componentes: header/content/footer vía funciones, repetidos.
// ---------------------------------------------------------------------------

fn classic_header(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId, index: usize) {
    mount_text_classic(tree, scope, parent, format!("header {index}"), TITLE_SIZE);
}

fn classic_content(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId, index: usize) {
    mount_text_classic(tree, scope, parent, format!("contenido {index}"), TEXT_SIZE);
}

fn classic_footer(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId, index: usize) {
    mount_text_classic(tree, scope, parent, format!("footer {index}"), TEXT_SIZE);
}

fn classic_component(tree: &mut WidgetTree, scope: &Scope, root: WidgetId, index: usize) {
    let card = mount_container_classic(tree, scope, root, column_style());
    classic_header(tree, scope, card, index);
    classic_content(tree, scope, card, index);
    classic_footer(tree, scope, card, index);
    let listener = tree.add_click_listener(card, Box::new(|_, _| {}));
    let _ = scope.own_listener(listener);
}

fn ctx_header(ui: &mut UiContext<'_>, index: usize) {
    mount_text_ctx(ui, format!("header {index}"), TITLE_SIZE);
}

fn ctx_content(ui: &mut UiContext<'_>, index: usize) {
    mount_text_ctx(ui, format!("contenido {index}"), TEXT_SIZE);
}

fn ctx_footer(ui: &mut UiContext<'_>, index: usize) {
    mount_text_ctx(ui, format!("footer {index}"), TEXT_SIZE);
}

fn ctx_component(ui: &mut UiContext<'_>, index: usize) -> bool {
    ui.mount_container_with(ContainerProps::new(column_style()), |card| {
        let card_id = card.parent();
        let listened = card.listen_click(card_id, Box::new(|_, _| {})).is_some();
        ctx_header(card, index);
        ctx_content(card, index);
        ctx_footer(card, index);
        listened
    })
    .expect("card válida")
    .1
}

fn build_components_classic(tree: &mut WidgetTree, root: WidgetId, total: usize) -> Built {
    let scope = Scope::new();
    let cards = total.saturating_sub(1) / 4;
    for index in 0..cards {
        classic_component(tree, &scope, root, index);
    }
    Built {
        scope,
        listeners: cards,
        scopes: 1,
    }
}

fn build_components_ctx(tree: &mut WidgetTree, root: WidgetId, total: usize) -> Built {
    let scope = Scope::new();
    let cards = total.saturating_sub(1) / 4;
    let mut listeners = 0;
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for index in 0..cards {
            if ctx_component(&mut cx, index) {
                listeners += 1;
            }
        }
    }
    Built {
        scope,
        listeners,
        scopes: 1,
    }
}

// ---------------------------------------------------------------------------
// Escenario de ciclos: montar + layout + desmontar N veces.
// ---------------------------------------------------------------------------

fn build_cycle_classic(tree: &mut WidgetTree, root: WidgetId) -> Built {
    let scope = Scope::new();
    let card = mount_container_classic(tree, &scope, root, column_style());
    mount_text_classic(tree, &scope, card, String::from("ciclo"), TEXT_SIZE);
    mount_text_classic(tree, &scope, card, String::from("ciclo"), TEXT_SIZE);
    Built {
        scope,
        listeners: 0,
        scopes: 1,
    }
}

fn build_cycle_ctx(tree: &mut WidgetTree, root: WidgetId) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        let _ = cx
            .mount_container_with(ContainerProps::new(column_style()), |card| {
                mount_text_ctx(card, String::from("ciclo"), TEXT_SIZE);
                mount_text_ctx(card, String::from("ciclo"), TEXT_SIZE);
            })
            .expect("card válida");
    }
    Built {
        scope,
        listeners: 0,
        scopes: 1,
    }
}

// ---------------------------------------------------------------------------
// Validación de equivalencia estructural.
// ---------------------------------------------------------------------------

fn assert_same_shape(a_tree: &WidgetTree, a_id: WidgetId, b_tree: &WidgetTree, b_id: WidgetId) {
    let a_children = a_tree.children(a_id);
    let b_children = b_tree.children(b_id);
    assert_eq!(
        a_children.len(),
        b_children.len(),
        "mismo número de hijos por padre"
    );
    for (a_child, b_child) in a_children.iter().zip(b_children.iter()) {
        assert_same_shape(a_tree, *a_child, b_tree, *b_child);
    }
}

fn compare_trees(a: &Fixture, b: &Fixture) {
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
    assert_same_shape(&a.tree, a.root, &b.tree, b.root);
}

fn validate_scenario(
    total: usize,
    classic: fn(&mut WidgetTree, WidgetId, usize) -> Built,
    ctx: fn(&mut WidgetTree, WidgetId, usize) -> Built,
) {
    let mut a = fixture();
    let a_built = classic(&mut a.tree, a.root, total);
    let mut b = fixture();
    let b_built = ctx(&mut b.tree, b.root, total);
    compare_trees(&a, &b);
    assert_eq!(a_built.scopes, b_built.scopes, "mismos scopes por montaje");
    assert_eq!(
        a_built.listeners, b_built.listeners,
        "mismos listeners por montaje"
    );
    assert_eq!(a_built.scopes, 1, "un scope por montaje");
}

fn validate_cycles() {
    let mut a = fixture();
    let a_built = build_cycle_classic(&mut a.tree, a.root);
    let mut b = fixture();
    let b_built = build_cycle_ctx(&mut b.tree, b.root);
    compare_trees(&a, &b);
    assert_eq!(a_built.scopes, b_built.scopes);
    assert_eq!(a_built.listeners, b_built.listeners);
}

// ---------------------------------------------------------------------------
// Medición.
// ---------------------------------------------------------------------------

fn measure_mount(build: impl Fn(&mut WidgetTree, WidgetId) -> Built) -> Report {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let mut built = build(&mut tree, root);
        let _ = tree.compute_layout(root, viewport());
        built.scope.dismount(&mut tree);
        assert_eq!(tree.len(), 1, "warmup: el árbol vuelve al baseline");
    }

    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);
    let mut alloc_samples = Vec::with_capacity(SAMPLES);
    let mut nodes = 0;
    let mut scopes = 0;
    let mut listeners = 0;

    for _ in 0..SAMPLES {
        let Fixture { mut tree, root } = fixture();

        start_tracking();
        let clock = Instant::now();
        let mut built = build(&mut tree, root);
        let mount_elapsed = clock.elapsed();
        let allocs = stop_tracking();
        mount_samples.push(mount_elapsed.as_secs_f64() * 1_000_000.0);
        alloc_samples.push(allocs);

        let clock = Instant::now();
        let computed = tree.compute_layout(root, viewport());
        layout_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        assert!(computed, "compute_layout debía correr");

        nodes = tree.len();
        scopes = built.scopes;
        listeners = built.listeners;

        let clock = Instant::now();
        built.scope.dismount(&mut tree);
        dismount_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        assert_eq!(tree.len(), 1, "dismount: el árbol vuelve al baseline");
        assert_eq!(tree.stats().detached, 0, "sin nodos colgados");
    }

    Report {
        mount: timing_from(mount_samples),
        layout: timing_from(layout_samples),
        dismount: timing_from(dismount_samples),
        nodes,
        scopes,
        listeners,
        allocs: Some(median_usize(&alloc_samples)),
    }
}

struct CycleTotals {
    mount: f64,
    layout: f64,
    dismount: f64,
    allocs: usize,
    nodes: usize,
    scopes: usize,
    listeners: usize,
}

fn run_cycles(
    tree: &mut WidgetTree,
    root: WidgetId,
    build: &impl Fn(&mut WidgetTree, WidgetId) -> Built,
) -> CycleTotals {
    let mut totals = CycleTotals {
        mount: 0.0,
        layout: 0.0,
        dismount: 0.0,
        allocs: 0,
        nodes: 0,
        scopes: 0,
        listeners: 0,
    };
    for _ in 0..CYCLES {
        start_tracking();
        let clock = Instant::now();
        let mut built = build(tree, root);
        totals.mount += clock.elapsed().as_secs_f64() * 1_000_000.0;
        totals.allocs += stop_tracking();

        totals.nodes = tree.len();
        totals.scopes = built.scopes;
        totals.listeners = built.listeners;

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

fn measure_cycles(build: impl Fn(&mut WidgetTree, WidgetId) -> Built) -> Report {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let _ = run_cycles(&mut tree, root, &build);
    }

    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);
    let mut alloc_samples = Vec::with_capacity(SAMPLES);
    let mut nodes = 0;
    let mut scopes = 0;
    let mut listeners = 0;

    for _ in 0..SAMPLES {
        let Fixture { mut tree, root } = fixture();
        let totals = run_cycles(&mut tree, root, &build);
        let cycles = CYCLES as f64;
        mount_samples.push(totals.mount / cycles);
        layout_samples.push(totals.layout / cycles);
        dismount_samples.push(totals.dismount / cycles);
        alloc_samples.push((totals.allocs as f64 / cycles).round() as usize);
        nodes = totals.nodes;
        scopes = totals.scopes;
        listeners = totals.listeners;
    }

    Report {
        mount: timing_from(mount_samples),
        layout: timing_from(layout_samples),
        dismount: timing_from(dismount_samples),
        nodes,
        scopes,
        listeners,
        allocs: Some(median_usize(&alloc_samples)),
    }
}

// ---------------------------------------------------------------------------
// Salida.
// ---------------------------------------------------------------------------

fn run_scenario(
    rows: &mut Vec<Row>,
    scenario: &str,
    total: usize,
    classic: fn(&mut WidgetTree, WidgetId, usize) -> Built,
    ctx: fn(&mut WidgetTree, WidgetId, usize) -> Built,
) {
    validate_scenario(total, classic, ctx);
    rows.push(Row {
        scenario: scenario.to_string(),
        api: "clasica",
        report: measure_mount(|tree, root| classic(tree, root, total)),
    });
    rows.push(Row {
        scenario: scenario.to_string(),
        api: "UiContext",
        report: measure_mount(|tree, root| ctx(tree, root, total)),
    });
}

fn run_cycle_scenario(rows: &mut Vec<Row>) {
    validate_cycles();
    rows.push(Row {
        scenario: format!("ciclos_x{CYCLES}"),
        api: "clasica",
        report: measure_cycles(build_cycle_classic),
    });
    rows.push(Row {
        scenario: format!("ciclos_x{CYCLES}"),
        api: "UiContext",
        report: measure_cycles(build_cycle_ctx),
    });
}

fn print_table(rows: &[Row]) {
    println!(
        "escenario | api | mount_med_us | mount_p10 | mount_p90 | layout_med_us | layout_p10 | layout_p90 | dismount_med_us | dismount_p10 | dismount_p90 | nodos | scopes | listeners | allocs"
    );
    for row in rows {
        let report = &row.report;
        let allocs = report
            .allocs
            .map_or_else(|| "no medido".to_string(), |value| value.to_string());
        println!(
            "{} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} | {} | {}",
            row.scenario,
            row.api,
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
            allocs,
        );
    }
}

fn percent_overhead(classic: f64, ctx: f64) -> f64 {
    if classic > 0.0 {
        (ctx - classic) / classic * 100.0
    } else {
        0.0
    }
}

fn print_overhead(rows: &[Row]) {
    println!("\noverhead UiContext vs clasica (%):");
    println!("escenario | mount_% | layout_% | dismount_% | allocs_%");
    for pair in rows.as_chunks::<2>().0 {
        let classic = &pair[0];
        let ctx = &pair[1];
        let allocs = match (classic.report.allocs, ctx.report.allocs) {
            (Some(a), Some(b)) => format!("{:.2}", percent_overhead(a as f64, b as f64)),
            _ => "no medido".to_string(),
        };
        println!(
            "{} | {:.2} | {:.2} | {:.2} | {}",
            classic.scenario,
            percent_overhead(classic.report.mount.median, ctx.report.mount.median),
            percent_overhead(classic.report.layout.median, ctx.report.layout.median),
            percent_overhead(classic.report.dismount.median, ctx.report.dismount.median),
            allocs,
        );
    }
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
        run_scenario(
            &mut rows,
            &format!("flat_{total}"),
            total,
            build_flat_classic,
            build_flat_ctx,
        );
        run_scenario(
            &mut rows,
            &format!("nested_{total}"),
            total,
            build_nested_classic,
            build_nested_ctx,
        );
        run_scenario(
            &mut rows,
            &format!("comp_{total}"),
            total,
            build_components_classic,
            build_components_ctx,
        );
    }
    run_cycle_scenario(&mut rows);

    print_table(&rows);
    print_overhead(&rows);
}

fn main() {
    run_benchmark();
}

/// Entrada de test del example. Los examples tienen `test = false` por
/// defecto, así que `cargo test -p ui` NO ejecuta esto: solo corre apuntando
/// explícitamente al example con
/// `cargo test --release -p ui --example bench_2a`.
#[cfg(test)]
mod tests {
    #[test]
    fn bench_2a_runs() {
        super::run_benchmark();
    }
}
