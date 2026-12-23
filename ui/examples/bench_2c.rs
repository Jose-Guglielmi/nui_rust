//! Benchmark 2C: composición por funciones frente a la API clásica.
//!
//! ```text
//! cargo run --release -p ui --example bench_2c
//! ```
//!
//! Arnés adaptado de `ui/examples/bench_2b.rs`: WARMUP=3, SAMPLES=15,
//! CYCLES=100, mediana/p10/p90, creación del árbol/raíz y `drop` fuera de los
//! cronómetros, layout y dismount en bloques separados del montaje, y asserts
//! de equivalencia estructural (nº de nodos y listeners) al inicio de cada
//! escenario.
//!
//! Escenarios de montaje/layout (cada uno con variante `clasica` y `composicion`):
//!
//! 1. componentes por funciones (`func_N`);
//! 2. componentes con props (`props_N`);
//! 3. componentes con múltiples slots (`slots_N`);
//! 4. componentes con handles compuestos (`handles_N`);
//! 5. formularios con varios editores (`form_N`);
//! 6. edición de textos de 1/10/50 KB (`texto_KB`);
//! 7. layout flexible de editores (`layout_N`);
//! 8. montaje/desmontaje repetido (`ciclos_x100`).
//!
//! Escenarios de evento (medidos SOLO con la API de composición/builders para
//! no mezclar el coste de API con el del despacho; tabla dedicada
//! `eventos (par controlado)`):
//!
//! 9. trabajo real con callback clásico (`evento_trabajo_real_clasico_50`) y
//!    con callback con árbol (`evento_trabajo_real_arbol_50`): hacen trabajo
//!    distinto (incrementar un contador frente a copiar el texto y actualizar
//!    una etiqueta), por lo que NO son comparables entre sí; se conservan como
//!    ejemplos de trabajo real;
//! 10. par controlado con el MISMO trabajo (un `Rc<Cell<u64>>` por evento):
//!     `evento_ctrl_clasico_50` (`on_change`) y `evento_ctrl_arbol_50`
//!     (`on_change_with_tree` que ignora árbol y texto); mismo texto inicial,
//!     mismo evento, 50 editores, mismo layout previo y ningún otro handler;
//! 11. `evento_sin_handlers_50`: mismo texto/evento/editores sin handler de
//!     usuario, para separar el despacho del editor del de la API de handlers.
//!
//! Por escenario se mide: configuración del plan (fuera del árbol), montaje,
//! primer layout, coste de un evento Change (despacho de una tecla), coste de
//! actualización de una propiedad (solo `handles_N`), dismount, nº de nodos,
//! scopes, listeners registrados por el bench, pasadas de layout efectivas,
//! shapings y wakes pendientes al terminar.
//!
//! En una pasada SEPARADA de la de tiempos (tras el warmup y fuera de los
//! bucles cronometrados) se miden asignaciones, reallocaciones y bytes de
//! montaje, primer layout, evento y desmontaje con un `#[global_allocator]` de
//! conteo. También se reporta el contador público de listeners post-layout del
//! árbol (`post_layout_listener_count` / `post_layout_hook_count`).
//!
//! No se miden: clones de `String` (no distinguibles de otras asignaciones sin
//! instrumentación de engine/ui), listeners internos generales (requieren API
//! de engine; solo se expone el contador post-layout) y GPU (bench headless,
//! requiere instrumentación del renderer fuera del alcance 2C).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::taffy::prelude::Size;
use engine::taffy::{
    AlignItems, Dimension, FlexDirection, LengthPercentage, LengthPercentageAuto, Rect, Style,
};
use engine::tree::{Border, Paint, WidgetId, WidgetTree};
use ui::builders::percent;
use ui::compose::{self, ContainerProps, TextHandle, text_paint};
use ui::controls::editor_style::EditorTextStyle;
use ui::controls::text_area::{TextAreaProps, mount_text_area_styled};
use ui::controls::text_field::{TextFieldProps, mount_text_field_styled};
use ui::{ContextStore, Scope, UiContext};

const WARMUP: usize = 3;
const SAMPLES: usize = 15;
const CYCLES: usize = 100;
const EVENT_FIELDS: usize = 50;
const TEXT_SIZE: f32 = 14.0;
const TITLE_SIZE: f32 = 16.0;
const INK: [f32; 4] = [0.10, 0.10, 0.12, 1.0];
const SURFACE: [f32; 4] = [0.96, 0.97, 0.99, 1.0];
const ACCENT: [f32; 4] = [0.15, 0.39, 0.92, 1.0];
const OK: [f32; 4] = [0.05, 0.55, 0.30, 1.0];
const DANGER: [f32; 4] = [0.78, 0.16, 0.18, 1.0];
const ACCENTS: [[f32; 4]; 3] = [ACCENT, OK, DANGER];

// ---------------------------------------------------------------------------
// Allocator de conteo (solo este ejemplo).
// ---------------------------------------------------------------------------

/// Contador global de asignaciones sobre `System`.
///
/// Usa `AtomicU64` con `Ordering::Relaxed`: tres operaciones atómicas baratas
/// por asignación. El mismo allocator está activo durante toda la ejecución,
/// así que su coste afecta por igual a las variantes `clasica` y `composicion`;
/// las cifras de tiempo no se comparan con una ejecución sin contador.
struct CountingAllocator;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static REALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        REALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        // Los bytes de un realloc se contabilizan por el tamaño solicitado.
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AllocSnapshot {
    allocs: u64,
    reallocs: u64,
    bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AllocDelta {
    allocs: usize,
    reallocs: usize,
    bytes: usize,
}

impl AllocSnapshot {
    fn since(self, earlier: Self) -> AllocDelta {
        AllocDelta {
            allocs: self.allocs.saturating_sub(earlier.allocs) as usize,
            reallocs: self.reallocs.saturating_sub(earlier.reallocs) as usize,
            bytes: self.bytes.saturating_sub(earlier.bytes) as usize,
        }
    }
}

fn alloc_snapshot() -> AllocSnapshot {
    AllocSnapshot {
        allocs: ALLOC_COUNT.load(Ordering::Relaxed),
        reallocs: REALLOC_COUNT.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
    }
}

/// Asignaciones de las fases de un escenario, en una pasada independiente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Memory {
    mount: AllocDelta,
    layout: AllocDelta,
    event: Option<AllocDelta>,
    dismount: AllocDelta,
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

fn median_delta(samples: &[AllocDelta]) -> AllocDelta {
    let mut allocs = Vec::with_capacity(samples.len());
    let mut reallocs = Vec::with_capacity(samples.len());
    let mut bytes = Vec::with_capacity(samples.len());
    for sample in samples {
        allocs.push(sample.allocs);
        reallocs.push(sample.reallocs);
        bytes.push(sample.bytes);
    }
    AllocDelta {
        allocs: median_usize(&allocs),
        reallocs: median_usize(&reallocs),
        bytes: median_usize(&bytes),
    }
}

struct Report {
    config: Timing,
    mount: Timing,
    layout: Timing,
    event: Option<Timing>,
    update: Option<Timing>,
    dismount: Timing,
    nodes: usize,
    scopes: usize,
    listeners: usize,
    post_layout_listeners: usize,
    post_layout_hooks: usize,
    layouts: usize,
    shapings: usize,
    wakes: usize,
    needs_layout: bool,
    revision: u64,
    memory: Memory,
}

struct Row {
    scenario: String,
    api: &'static str,
    report: Report,
}

/// Fila de la tabla dedicada de eventos (una sola API por escenario).
struct EventRow {
    scenario: String,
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
    event_target: Option<WidgetId>,
    update_target: Option<TextHandle>,
}

fn built(scope: Scope) -> Built {
    Built {
        scope,
        listeners: 0,
        event_target: None,
        update_target: None,
    }
}

// ---------------------------------------------------------------------------
// Estilos equivalentes para la variante clásica.
// ---------------------------------------------------------------------------

fn column_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        ..Style::default()
    }
}

fn row_style() -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::CENTER,
        ..Style::default()
    }
}

fn gap_column_style(gap: f32) -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        gap: Size {
            width: LengthPercentage::length(0.0),
            height: LengthPercentage::length(gap),
        },
        ..Style::default()
    }
}

fn card_style() -> Style {
    Style {
        padding: Rect::length(10.0),
        ..gap_column_style(4.0)
    }
}

fn panel_style() -> Style {
    Style {
        padding: Rect::length(10.0),
        ..gap_column_style(4.0)
    }
}

fn row_padding_style(padding_x: f32, padding_y: f32) -> Style {
    Style {
        flex_direction: FlexDirection::Row,
        padding: Rect {
            left: LengthPercentage::length(padding_x),
            right: LengthPercentage::length(padding_x),
            top: LengthPercentage::length(padding_y),
            bottom: LengthPercentage::length(padding_y),
        },
        ..Style::default()
    }
}

fn container_props(
    style: Style,
    paint: Paint,
    corner_radius: f32,
    border: Option<Border>,
) -> ContainerProps {
    ContainerProps {
        style,
        paint,
        corner_radius,
        border,
        children: Vec::new(),
        scroll: None,
    }
}

fn classic_text(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    content: &str,
    font_size: f32,
) -> TextHandle {
    compose::mount_text(
        tree,
        scope,
        Some(parent),
        content,
        Style::default(),
        text_paint(content, font_size, INK),
    )
}

fn composed_text(ui: &mut UiContext<'_>, content: &str, font_size: f32) -> TextHandle {
    ui.text(content).font_size(font_size).color(INK).mount()
}

fn set_width_percent(tree: &mut WidgetTree, id: WidgetId, fraction: f32) {
    let mut style = tree.style(id).clone();
    style.size.width = Dimension::percent(fraction);
    tree.set_style(id, style);
}

/// Estilo de texto de editor usado por la variante clásica: equivalente a
/// `.font_size(TEXT_SIZE)` de los builders.
fn editor_text_style() -> EditorTextStyle {
    EditorTextStyle {
        font_size: Some(TEXT_SIZE),
        ..EditorTextStyle::default()
    }
}

// ---------------------------------------------------------------------------
// Planes de escenario (compartidos por ambas APIs).
// ---------------------------------------------------------------------------

struct CardSpec {
    title: String,
    body: String,
    accent: [f32; 4],
}

struct PanelSpec {
    header: String,
    body: String,
    footer: String,
}

struct CounterSpec {
    label: String,
    action: String,
}

struct FieldSpec {
    placeholder: String,
    value: String,
}

struct TextSpec {
    value: String,
}

fn make_cards(total: usize, varied: bool) -> Vec<CardSpec> {
    (0..total)
        .map(|index| CardSpec {
            title: format!("tarjeta {index}"),
            body: format!("cuerpo {index}"),
            accent: if varied {
                ACCENTS[index % ACCENTS.len()]
            } else {
                ACCENT
            },
        })
        .collect()
}

fn make_panels(total: usize) -> Vec<PanelSpec> {
    (0..total)
        .map(|index| PanelSpec {
            header: format!("header {index}"),
            body: format!("body {index}"),
            footer: format!("footer {index}"),
        })
        .collect()
}

fn make_counters(total: usize) -> Vec<CounterSpec> {
    (0..total)
        .map(|index| CounterSpec {
            label: format!("contador {index}"),
            action: String::from("+1"),
        })
        .collect()
}

fn make_fields(total: usize) -> Vec<FieldSpec> {
    (0..total)
        .map(|index| FieldSpec {
            placeholder: format!("campo {index}"),
            value: String::new(),
        })
        .collect()
}

fn make_forms(total: usize) -> Vec<FieldSpec> {
    make_fields(total)
}

fn make_text_plan(kb: usize) -> Vec<TextSpec> {
    vec![TextSpec {
        value: "x".repeat(kb * 1024),
    }]
}

fn make_layout(total: usize) -> Vec<FieldSpec> {
    (0..total)
        .map(|index| match index % 3 {
            0 => FieldSpec {
                placeholder: String::new(),
                value: String::from("90 px"),
            },
            1 => FieldSpec {
                placeholder: String::from("fill + grow"),
                value: String::new(),
            },
            _ => FieldSpec {
                placeholder: String::new(),
                value: String::from("30 %"),
            },
        })
        .collect()
}

fn make_cycle() -> Vec<CardSpec> {
    make_cards(1, false)
}

// ---------------------------------------------------------------------------
// 1-2. Componentes por funciones y con props.
// ---------------------------------------------------------------------------

fn classic_card(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    spec: &CardSpec,
) -> WidgetId {
    let card = compose::mount_container(
        tree,
        scope,
        Some(parent),
        container_props(
            card_style(),
            Paint::Solid { color: SURFACE },
            8.0,
            Some(Border {
                width: 1.0,
                color: spec.accent,
            }),
        ),
    );
    let id = card.id();
    let _ = classic_text(tree, scope, id, &spec.title, TITLE_SIZE);
    let _ = classic_text(tree, scope, id, &spec.body, TEXT_SIZE);
    id
}

fn composed_card(ui: &mut UiContext<'_>, spec: &CardSpec) -> WidgetId {
    ui.column()
        .padding(10.0)
        .gap(4.0)
        .background(SURFACE)
        .border(1.0, spec.accent)
        .radius(8.0)
        .children(|ui| {
            let _ = composed_text(ui, &spec.title, TITLE_SIZE);
            let _ = composed_text(ui, &spec.body, TEXT_SIZE);
        })
        .id()
}

fn mount_cards_classic(tree: &mut WidgetTree, root: WidgetId, specs: Vec<CardSpec>) -> Built {
    let scope = Scope::new();
    for spec in specs {
        let _ = classic_card(tree, &scope, root, &spec);
    }
    built(scope)
}

fn mount_cards_composed(tree: &mut WidgetTree, root: WidgetId, specs: Vec<CardSpec>) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for spec in specs {
            let _ = composed_card(&mut cx, &spec);
        }
    }
    built(scope)
}

// ---------------------------------------------------------------------------
// 3. Componentes con múltiples slots.
// ---------------------------------------------------------------------------

fn classic_panel(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId, spec: &PanelSpec) {
    let panel = compose::mount_container(
        tree,
        scope,
        Some(parent),
        container_props(
            panel_style(),
            Paint::Solid { color: SURFACE },
            8.0,
            Some(Border {
                width: 1.0,
                color: ACCENT,
            }),
        ),
    );
    let id = panel.id();
    let _ = classic_text(tree, scope, id, &spec.header, TEXT_SIZE);
    let _ = classic_text(tree, scope, id, &spec.body, TEXT_SIZE);
    let _ = classic_text(tree, scope, id, &spec.footer, TEXT_SIZE);
}

fn composed_panel(ui: &mut UiContext<'_>, spec: &PanelSpec) -> WidgetId {
    ui.column()
        .padding(10.0)
        .gap(4.0)
        .background(SURFACE)
        .border(1.0, ACCENT)
        .radius(8.0)
        .children(|ui| {
            let _ = composed_text(ui, &spec.header, TEXT_SIZE);
            let _ = composed_text(ui, &spec.body, TEXT_SIZE);
            let _ = composed_text(ui, &spec.footer, TEXT_SIZE);
        })
        .id()
}

fn mount_panels_classic(tree: &mut WidgetTree, root: WidgetId, specs: Vec<PanelSpec>) -> Built {
    let scope = Scope::new();
    for spec in specs {
        classic_panel(tree, &scope, root, &spec);
    }
    built(scope)
}

fn mount_panels_composed(tree: &mut WidgetTree, root: WidgetId, specs: Vec<PanelSpec>) -> Built {
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for spec in specs {
            let _ = composed_panel(&mut cx, &spec);
        }
    }
    built(scope)
}

// ---------------------------------------------------------------------------
// 4. Handles compuestos.
// ---------------------------------------------------------------------------

fn classic_counter(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: WidgetId,
    spec: &CounterSpec,
) -> (WidgetId, TextHandle) {
    let card = compose::mount_container(
        tree,
        scope,
        Some(parent),
        container_props(
            panel_style(),
            Paint::Solid { color: SURFACE },
            8.0,
            Some(Border {
                width: 1.0,
                color: ACCENT,
            }),
        ),
    );
    let card_id = card.id();
    let label = classic_text(tree, scope, card_id, &spec.label, TEXT_SIZE);
    let action = compose::mount_container(
        tree,
        scope,
        Some(card_id),
        container_props(
            row_padding_style(10.0, 6.0),
            Paint::Solid { color: ACCENT },
            8.0,
            None,
        ),
    );
    let action_id = action.id();
    let _ = classic_text(tree, scope, action_id, &spec.action, TEXT_SIZE);
    let target = label.clone();
    let listener = tree.add_click_listener(
        action_id,
        Box::new(move |tree, _| {
            target.set_text(tree, "contador actualizado");
        }),
    );
    let _ = scope.own_listener(listener);
    (card_id, label)
}

fn composed_counter(ui: &mut UiContext<'_>, spec: &CounterSpec) -> TextHandle {
    let (_, label) = ui
        .column()
        .padding(10.0)
        .gap(4.0)
        .background(SURFACE)
        .border(1.0, ACCENT)
        .radius(8.0)
        .children_with(|ui| {
            let label = composed_text(ui, &spec.label, TEXT_SIZE);
            let target = label.clone();
            let _ = ui
                .row()
                .padding_x(10.0)
                .padding_y(6.0)
                .background(ACCENT)
                .radius(8.0)
                .on_click(Box::new(move |tree, _| {
                    target.set_text(tree, "contador actualizado");
                }))
                .children(|ui| {
                    let _ = composed_text(ui, &spec.action, TEXT_SIZE);
                });
            label
        })
        .expect("el contador monta");
    label
}

fn mount_counters_classic(tree: &mut WidgetTree, root: WidgetId, specs: Vec<CounterSpec>) -> Built {
    let scope = Scope::new();
    let mut listeners = 0;
    let mut update_target = None;
    for (index, spec) in specs.iter().enumerate() {
        let (_, label) = classic_counter(tree, &scope, root, spec);
        listeners += 1;
        if index == 0 {
            update_target = Some(label);
        }
    }
    Built {
        scope,
        listeners,
        event_target: None,
        update_target,
    }
}

fn mount_counters_composed(
    tree: &mut WidgetTree,
    root: WidgetId,
    specs: Vec<CounterSpec>,
) -> Built {
    let scope = Scope::new();
    let mut listeners = 0;
    let mut update_target = None;
    {
        let mut cx = UiContext::new(tree, &scope, root).expect("raíz válida");
        for (index, spec) in specs.iter().enumerate() {
            let label = composed_counter(&mut cx, spec);
            listeners += 1;
            if index == 0 {
                update_target = Some(label);
            }
        }
    }
    Built {
        scope,
        listeners,
        event_target: None,
        update_target,
    }
}

// ---------------------------------------------------------------------------
// 5. Formularios con varios editores.
// ---------------------------------------------------------------------------

fn classic_form(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    parent: WidgetId,
) -> usize {
    let form = compose::mount_container(
        tree,
        scope,
        Some(parent),
        container_props(gap_column_style(4.0), Paint::None, 0.0, None),
    );
    let form_id = form.id();
    let _ = classic_text(tree, scope, form_id, "formulario", TEXT_SIZE);

    let name = mount_text_field_styled(
        tree,
        scope,
        store,
        Some(form_id),
        TextFieldProps {
            placeholder: String::from("Nombre"),
            ..TextFieldProps::default()
        },
        &editor_text_style(),
    );
    set_width_percent(tree, name.id(), 1.0);

    let email = mount_text_field_styled(
        tree,
        scope,
        store,
        Some(form_id),
        TextFieldProps {
            placeholder: String::from("Correo"),
            ..TextFieldProps::default()
        },
        &editor_text_style(),
    );
    set_width_percent(tree, email.id(), 1.0);

    let submit = compose::mount_container(
        tree,
        scope,
        Some(form_id),
        container_props(
            row_padding_style(12.0, 8.0),
            Paint::Solid { color: ACCENT },
            8.0,
            None,
        ),
    );
    let submit_id = submit.id();
    let _ = classic_text(tree, scope, submit_id, "Enviar", TEXT_SIZE);
    let listener = tree.add_click_listener(submit_id, Box::new(|_, _| {}));
    let _ = scope.own_listener(listener);
    1
}

fn composed_form(ui: &mut UiContext<'_>) -> usize {
    let (form, ()) = ui
        .column()
        .gap(4.0)
        .children_with(|ui| {
            let _ = composed_text(ui, "formulario", TEXT_SIZE);
            let _ = ui
                .text_field()
                .placeholder("Nombre")
                .fill_width()
                .font_size(TEXT_SIZE)
                .mount()
                .expect("campo Nombre");
            let _ = ui
                .text_field()
                .placeholder("Correo")
                .fill_width()
                .font_size(TEXT_SIZE)
                .mount()
                .expect("campo Correo");
            let _ = ui
                .row()
                .padding_x(12.0)
                .padding_y(8.0)
                .background(ACCENT)
                .radius(8.0)
                .on_click(Box::new(|_, _| {}))
                .children(|ui| {
                    let _ = composed_text(ui, "Enviar", TEXT_SIZE);
                });
        })
        .expect("el formulario monta");
    let _ = form;
    1
}

fn mount_forms_classic(tree: &mut WidgetTree, root: WidgetId, specs: Vec<FieldSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let mut listeners = 0;
    for _ in specs {
        listeners += classic_form(tree, &scope, &store, root);
    }
    Built {
        scope,
        listeners,
        event_target: None,
        update_target: None,
    }
}

fn mount_forms_composed(tree: &mut WidgetTree, root: WidgetId, specs: Vec<FieldSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let mut listeners = 0;
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        for _ in specs {
            listeners += composed_form(&mut cx);
        }
    }
    Built {
        scope,
        listeners,
        event_target: None,
        update_target: None,
    }
}

// ---------------------------------------------------------------------------
// 9-11. Eventos: trabajo real (no comparable) y par controlado de despacho.
// ---------------------------------------------------------------------------

fn key_char(c: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(c),
        text: Some(c),
        modifiers: KeyModifiers::default(),
    }
}

/// Handler de usuario de los escenarios controlados. `Classic` usa `on_change`
/// y `Tree` usa `on_change_with_tree`; ambos hacen EXACTAMENTE el mismo trabajo
/// (incrementar un `Rc<Cell<u64>>`) e ignoran el árbol y el texto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventHandler {
    None,
    Classic,
    Tree,
}

/// Trabajo real conservado del bench anterior: `with_tree = false` incrementa
/// un contador; `with_tree = true` copia el texto a una etiqueta. Ambos usan la
/// API de composición. NO son comparables entre sí (trabajo distinto).
fn mount_event_real_work(
    tree: &mut WidgetTree,
    root: WidgetId,
    specs: Vec<FieldSpec>,
    with_tree: bool,
) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let mut event_target = None;
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        for (index, spec) in specs.into_iter().enumerate() {
            let label = composed_text(&mut cx, "", TEXT_SIZE);
            let mut builder = cx
                .text_field()
                .placeholder(spec.placeholder)
                .value(spec.value)
                .fill_width()
                .font_size(TEXT_SIZE);
            if with_tree {
                let target = label.clone();
                builder = builder.on_change_with_tree(move |tree, text| {
                    target.set_text(tree, text.to_string());
                });
            } else {
                let hits = Rc::new(Cell::new(0_u64));
                builder = builder.on_change(move |_text| {
                    hits.set(hits.get() + 1);
                });
            }
            let _ = label.id();
            let field = builder.mount().expect("campo de evento real");
            if index == 0 {
                event_target = Some(field.id());
            }
        }
    }
    Built {
        scope,
        listeners: 0,
        event_target,
        update_target: None,
    }
}

/// Par controlado y escenario sin handlers: misma API (composición), mismo
/// texto inicial, mismo evento, mismos 50 editores, mismo layout previo y
/// ningún otro handler. La única diferencia entre `Classic` y `Tree` es la vía
/// de despacho; `None` no registra handler de usuario.
///
/// El contador es compartido por todos los editores y se devuelve al llamador
/// (vía `hits`) para verificar que avanza exactamente 1 por evento.
fn mount_event_controlled(
    tree: &mut WidgetTree,
    root: WidgetId,
    specs: Vec<FieldSpec>,
    handler: EventHandler,
    hits: Option<Rc<Cell<u64>>>,
) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let hits = if handler == EventHandler::None {
        None
    } else {
        Some(hits.unwrap_or_else(|| Rc::new(Cell::new(0_u64))))
    };
    let mut event_target = None;
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        for (index, spec) in specs.into_iter().enumerate() {
            let mut builder = cx
                .text_field()
                .placeholder(spec.placeholder)
                .value(spec.value)
                .fill_width()
                .font_size(TEXT_SIZE);
            match handler {
                EventHandler::None => {}
                EventHandler::Classic => {
                    let hits = hits.clone().expect("contador del evento controlado");
                    builder = builder.on_change(move |_text| {
                        hits.set(hits.get() + 1);
                    });
                }
                EventHandler::Tree => {
                    let hits = hits.clone().expect("contador del evento controlado");
                    builder = builder.on_change_with_tree(move |_tree, _text| {
                        hits.set(hits.get() + 1);
                    });
                }
            }
            let field = builder.mount().expect("campo de evento controlado");
            if index == 0 {
                event_target = Some(field.id());
            }
        }
    }
    Built {
        scope,
        listeners: 0,
        event_target,
        update_target: None,
    }
}

// ---------------------------------------------------------------------------
// 8. Textos de 1/10/50 KB.
// ---------------------------------------------------------------------------

fn mount_text_classic(tree: &mut WidgetTree, root: WidgetId, plan: Vec<TextSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let spec = plan.into_iter().next().expect("un texto");
    let mut props = TextAreaProps::new(spec.value);
    props.placeholder = String::from("Texto largo");
    let area = mount_text_area_styled(
        tree,
        &scope,
        &store,
        Some(root),
        props,
        &editor_text_style(),
    );
    let id = area.id();
    let mut style = tree.style(id).clone();
    style.size.width = Dimension::percent(1.0);
    style.flex_grow = 1.0;
    style.min_size.height = LengthPercentageAuto::length(54.0);
    style.max_size.height = LengthPercentageAuto::length(110.0);
    tree.set_style(id, style);
    Built {
        scope,
        listeners: 0,
        event_target: Some(id),
        update_target: None,
    }
}

fn mount_text_composed(tree: &mut WidgetTree, root: WidgetId, plan: Vec<TextSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let spec = plan.into_iter().next().expect("un texto");
    let event_target;
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        let area = cx
            .text_area()
            .placeholder("Texto largo")
            .value(spec.value)
            .fill_width()
            .grow(1.0)
            .min_height(54.0)
            .max_height(110.0)
            .font_size(TEXT_SIZE)
            .mount()
            .expect("área de texto");
        event_target = Some(area.id());
    }
    Built {
        scope,
        listeners: 0,
        event_target,
        update_target: None,
    }
}

// ---------------------------------------------------------------------------
// 9. Layout flexible de editores.
// ---------------------------------------------------------------------------

fn apply_editor_layout(tree: &mut WidgetTree, id: WidgetId, mode: usize) {
    let mut style = tree.style(id).clone();
    match mode {
        0 => style.size.width = Dimension::length(90.0),
        1 => {
            style.size.width = Dimension::percent(1.0);
            style.flex_grow = 1.0;
        }
        _ => style.size.width = Dimension::percent(0.3),
    }
    tree.set_style(id, style);
}

fn mount_layout_classic(tree: &mut WidgetTree, root: WidgetId, specs: Vec<FieldSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    for chunk in specs.chunks(3) {
        let mut style = row_style();
        style.size.width = Dimension::percent(1.0);
        style.gap = Size {
            width: LengthPercentage::length(6.0),
            height: LengthPercentage::length(0.0),
        };
        let row = compose::mount_container(
            tree,
            &scope,
            Some(root),
            container_props(style, Paint::None, 0.0, None),
        );
        let row_id = row.id();
        for (mode, spec) in chunk.iter().enumerate() {
            let field = mount_text_field_styled(
                tree,
                &scope,
                &store,
                Some(row_id),
                TextFieldProps {
                    placeholder: spec.placeholder.clone(),
                    initial_value: spec.value.clone(),
                    ..TextFieldProps::default()
                },
                &editor_text_style(),
            );
            apply_editor_layout(tree, field.id(), mode);
        }
    }
    built(scope)
}

fn mount_layout_composed(tree: &mut WidgetTree, root: WidgetId, specs: Vec<FieldSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        for chunk in specs.chunks(3) {
            let _ = cx
                .row()
                .width(percent(100.0))
                .gap(6.0)
                .align_items(AlignItems::CENTER)
                .children(|ui| {
                    for (mode, spec) in chunk.iter().enumerate() {
                        let mut builder = ui
                            .text_field()
                            .value(spec.value.clone())
                            .placeholder(spec.placeholder.clone())
                            .font_size(TEXT_SIZE);
                        builder = match mode {
                            0 => builder.width(90.0),
                            1 => builder.fill_width().grow(1.0),
                            _ => builder.width(percent(30.0)),
                        };
                        let _ = builder.mount().expect("campo de layout");
                    }
                });
        }
    }
    built(scope)
}

// ---------------------------------------------------------------------------
// 10. Montaje y desmontaje repetido.
// ---------------------------------------------------------------------------

fn mount_cycle_classic(tree: &mut WidgetTree, root: WidgetId, plan: Vec<CardSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let spec = plan.into_iter().next().expect("un ciclo");
    let _ = classic_card(tree, &scope, root, &spec);
    let _ = mount_text_field_styled(
        tree,
        &scope,
        &store,
        Some(root),
        TextFieldProps {
            placeholder: String::from("ciclo"),
            ..TextFieldProps::default()
        },
        &editor_text_style(),
    );
    let _ = classic_text(tree, &scope, root, "etiqueta", TEXT_SIZE);
    built(scope)
}

fn mount_cycle_composed(tree: &mut WidgetTree, root: WidgetId, plan: Vec<CardSpec>) -> Built {
    let scope = Scope::new();
    let store = ContextStore::new();
    let spec = plan.into_iter().next().expect("un ciclo");
    {
        let mut cx = UiContext::new(tree, &scope, root)
            .expect("raíz válida")
            .with_context_store(&store);
        let _ = composed_card(&mut cx, &spec);
        let _ = cx
            .text_field()
            .placeholder("ciclo")
            .font_size(TEXT_SIZE)
            .mount()
            .expect("campo del ciclo");
        let _ = composed_text(&mut cx, "etiqueta", TEXT_SIZE);
    }
    built(scope)
}

// ---------------------------------------------------------------------------
// Validación de equivalencia estructural.
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
struct TextAt {
    depth: usize,
    child: usize,
    paint: Paint,
}

fn collect_text_at(
    tree: &WidgetTree,
    id: WidgetId,
    depth: usize,
    child: usize,
    out: &mut Vec<TextAt>,
) {
    let paint = tree.paint(id);
    if matches!(paint, Paint::Text { .. }) {
        out.push(TextAt {
            depth,
            child,
            paint: paint.clone(),
        });
    }
    for (index, next) in tree.children(id).iter().enumerate() {
        collect_text_at(tree, *next, depth + 1, index, out);
    }
}

fn collect_text_paints(tree: &WidgetTree, id: WidgetId, out: &mut Vec<Paint>) {
    let paint = tree.paint(id);
    if matches!(paint, Paint::Text { .. }) {
        out.push(paint.clone());
    }
    for child in tree.children(id) {
        collect_text_paints(tree, *child, out);
    }
}

fn assert_same_shape(
    label: &str,
    a: &Fixture,
    b: &Fixture,
    listeners_a: usize,
    listeners_b: usize,
) {
    assert_eq!(a.tree.len(), b.tree.len(), "{label}: mismo total de nodos");
    assert_eq!(
        a.tree.stats().reachable,
        b.tree.stats().reachable,
        "{label}: mismos nodos alcanzables"
    );
    assert_eq!(
        a.tree.stats().detached,
        b.tree.stats().detached,
        "{label}: sin diferencias de nodos detached"
    );
    assert_eq!(
        a.tree.children(a.root).len(),
        b.tree.children(b.root).len(),
        "{label}: mismos hijos bajo la raíz"
    );
    assert_eq!(
        listeners_a, listeners_b,
        "{label}: mismos listeners registrados"
    );
}

fn assert_same_texts(label: &str, a: &Fixture, b: &Fixture) {
    let mut a_texts = Vec::new();
    collect_text_at(&a.tree, a.root, 0, 0, &mut a_texts);
    let mut b_texts = Vec::new();
    collect_text_at(&b.tree, b.root, 0, 0, &mut b_texts);
    assert_eq!(
        a_texts, b_texts,
        "{label}: mismo orden y asociación de Paint::Text (profundidad + índice de hijo)"
    );
}

fn validate_pair<P>(
    label: &str,
    total: usize,
    make: impl Fn(usize) -> Vec<P>,
    classic: impl Fn(&mut WidgetTree, WidgetId, Vec<P>) -> Built,
    composed: impl Fn(&mut WidgetTree, WidgetId, Vec<P>) -> Built,
) {
    let mut a = fixture();
    let ba = classic(&mut a.tree, a.root, make(total));
    let mut b = fixture();
    let bb = composed(&mut b.tree, b.root, make(total));
    assert_same_shape(label, &a, &b, ba.listeners, bb.listeners);
    assert_same_texts(label, &a, &b);
}

/// Validación del escenario de layout flexible: además de la forma, exige que
/// cada editor tenga el mismo texto/valor y estilo que su equivalente clásico.
fn validate_layout(total: usize) {
    let mut a = fixture();
    let ba = mount_layout_classic(&mut a.tree, a.root, make_layout(total));
    let mut b = fixture();
    let bb = mount_layout_composed(&mut b.tree, b.root, make_layout(total));
    assert_same_shape("layout", &a, &b, ba.listeners, bb.listeners);
    assert_same_texts("layout", &a, &b);
    let mut texts = Vec::new();
    collect_text_paints(&a.tree, a.root, &mut texts);
    for expected in ["90 px", "fill + grow", "30 %"] {
        assert!(
            texts.iter().any(
                |paint| matches!(paint, Paint::Text { content, .. } if content.as_str() == expected)
            ),
            "layout: falta el texto/valor {expected}"
        );
    }
}

/// Verifica, ANTES de medir, que el par controlado incrementa el contador
/// exactamente 1 por evento en ambas vías de despacho, y que el escenario sin
/// handlers consume la tecla (sin contador de usuario).
fn validate_event_counters() {
    for (handler, label) in [
        (EventHandler::Classic, "evento_ctrl_clasico_50"),
        (EventHandler::Tree, "evento_ctrl_arbol_50"),
    ] {
        let Fixture { mut tree, root } = fixture();
        let hits = Rc::new(Cell::new(0_u64));
        let mut built = mount_event_controlled(
            &mut tree,
            root,
            make_fields(EVENT_FIELDS),
            handler,
            Some(hits.clone()),
        );
        let target = built.event_target.expect("campo de evento controlado");
        assert_eq!(hits.get(), 0, "{label}: el contador arranca en 0");
        for (expected, ch) in [(1_u64, 'a'), (2_u64, 'b')] {
            assert!(
                tree.invoke_on_key(target, &key_char(ch)),
                "{label}: el evento debe consumirse"
            );
            assert_eq!(
                hits.get(),
                expected,
                "{label}: el contador debe avanzar exactamente 1 por evento"
            );
        }
        built.scope.dismount(&mut tree);
        assert_eq!(tree.len(), 1, "{label}: el árbol vuelve al baseline");
    }

    let Fixture { mut tree, root } = fixture();
    let mut built = mount_event_controlled(
        &mut tree,
        root,
        make_fields(EVENT_FIELDS),
        EventHandler::None,
        None,
    );
    let target = built.event_target.expect("campo sin handlers");
    assert!(
        tree.invoke_on_key(target, &key_char('a')),
        "evento_sin_handlers_50: la tecla debe consumirse en el editor"
    );
    built.scope.dismount(&mut tree);
    assert_eq!(tree.len(), 1, "evento_sin_handlers_50: vuelve al baseline");
}

// ---------------------------------------------------------------------------
// Medición.
// ---------------------------------------------------------------------------

/// Pasada de memoria, independiente de la de tiempos.
///
/// Hace su propio warmup y, por muestra, mide deltas de asignaciones alrededor
/// de cada fase: montaje, primer layout, un evento (si el escenario lo tiene) y
/// desmontaje. El plan y el fixture se crean FUERA de los deltas, igual que en
/// la pasada de tiempos. Para `ciclos_x100` mide un ciclo representativo.
fn measure_memory<P>(
    total: usize,
    make: &impl Fn(usize) -> Vec<P>,
    mount: &impl Fn(&mut WidgetTree, WidgetId, Vec<P>) -> Built,
) -> Memory {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let plan = make(total);
        let mut built = mount(&mut tree, root, plan);
        if let Some(target) = built.event_target {
            let _ = tree.invoke_on_key(target, &key_char('a'));
        }
        if let Some(handle) = built.update_target.take() {
            handle.set_text(&mut tree, "actualizado");
        }
        let _ = tree.compute_layout(root, viewport());
        built.scope.dismount(&mut tree);
        assert_eq!(tree.len(), 1, "warmup memoria: el árbol vuelve al baseline");
    }

    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut event_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);

    for _ in 0..SAMPLES {
        let Fixture { mut tree, root } = fixture();
        let plan = make(total);

        let before = alloc_snapshot();
        let mut built = mount(&mut tree, root, plan);
        mount_samples.push(alloc_snapshot().since(before));

        let before = alloc_snapshot();
        let _ = tree.compute_layout(root, viewport());
        layout_samples.push(alloc_snapshot().since(before));

        if let Some(target) = built.event_target {
            let before = alloc_snapshot();
            let consumed = tree.invoke_on_key(target, &key_char('a'));
            event_samples.push(alloc_snapshot().since(before));
            assert!(consumed, "el carácter del evento debe consumirse");
            let _ = tree.compute_layout(root, viewport());
        }

        if let Some(handle) = built.update_target.take() {
            handle.set_text(&mut tree, "actualizado");
        }

        let before = alloc_snapshot();
        built.scope.dismount(&mut tree);
        dismount_samples.push(alloc_snapshot().since(before));
        assert_eq!(tree.len(), 1, "memoria: el árbol vuelve al baseline");
        assert_eq!(tree.stats().detached, 0, "memoria: sin nodos colgados");
    }

    Memory {
        mount: median_delta(&mount_samples),
        layout: median_delta(&layout_samples),
        event: (!event_samples.is_empty()).then(|| median_delta(&event_samples)),
        dismount: median_delta(&dismount_samples),
    }
}

fn measure<P>(
    total: usize,
    make: impl Fn(usize) -> Vec<P>,
    mount: impl Fn(&mut WidgetTree, WidgetId, Vec<P>) -> Built,
) -> Report {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let plan = make(total);
        let mut built = mount(&mut tree, root, plan);
        if let Some(target) = built.event_target {
            let _ = tree.invoke_on_key(target, &key_char('a'));
        }
        if let Some(handle) = built.update_target.take() {
            handle.set_text(&mut tree, "actualizado");
        }
        let _ = tree.compute_layout(root, viewport());
        built.scope.dismount(&mut tree);
        assert_eq!(tree.len(), 1, "warmup: el árbol vuelve al baseline");
    }

    let mut config_samples = Vec::with_capacity(SAMPLES);
    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut event_samples = Vec::with_capacity(SAMPLES);
    let mut update_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);
    let mut nodes = 0;
    let mut listeners = 0;
    let mut post_layout_listeners = 0;
    let mut post_layout_hooks = 0;
    let mut layouts = 0;
    let mut shapings = 0;
    let mut wakes = 0;
    let mut needs_layout = false;
    let mut revision = 0;

    for _ in 0..SAMPLES {
        let clock = Instant::now();
        let plan = black_box(make(total));
        config_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        drop(plan);

        let Fixture { mut tree, root } = fixture();
        let plan = make(total);

        let clock = Instant::now();
        let mut built = mount(&mut tree, root, plan);
        mount_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);

        nodes = tree.len();
        listeners = built.listeners;
        post_layout_listeners = tree.post_layout_listener_count();
        post_layout_hooks = tree.post_layout_hook_count();
        needs_layout = tree.needs_layout(viewport());
        revision = tree.revision();

        let shapings_before = tree.text_system().shaping_count();
        let clock = Instant::now();
        let computed = tree.compute_layout(root, viewport());
        layout_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        shapings = (tree.text_system().shaping_count() - shapings_before) as usize;
        layouts += usize::from(computed);

        if let Some(target) = built.event_target {
            let clock = Instant::now();
            let consumed = tree.invoke_on_key(target, &key_char('a'));
            event_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
            assert!(consumed, "el carácter del evento debe consumirse");
            let computed = tree.compute_layout(root, viewport());
            layouts += usize::from(computed);
        }

        if let Some(handle) = built.update_target.take() {
            let clock = Instant::now();
            handle.set_text(&mut tree, "actualizado");
            update_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        }

        let clock = Instant::now();
        built.scope.dismount(&mut tree);
        dismount_samples.push(clock.elapsed().as_secs_f64() * 1_000_000.0);
        wakes = tree.pending_wakes();
        assert_eq!(tree.len(), 1, "dismount: el árbol vuelve al baseline");
        assert_eq!(tree.stats().detached, 0, "sin nodos colgados");
    }

    Report {
        config: timing_from(config_samples),
        mount: timing_from(mount_samples),
        layout: timing_from(layout_samples),
        event: (!event_samples.is_empty()).then(|| timing_from(event_samples)),
        update: (!update_samples.is_empty()).then(|| timing_from(update_samples)),
        dismount: timing_from(dismount_samples),
        nodes,
        scopes: 1,
        listeners,
        post_layout_listeners,
        post_layout_hooks,
        layouts,
        shapings,
        wakes,
        needs_layout,
        revision,
        memory: measure_memory(total, &make, &mount),
    }
}

struct CycleTotals {
    config: f64,
    mount: f64,
    layout: f64,
    dismount: f64,
    layouts: usize,
    shapings: usize,
    nodes: usize,
    post_layout_listeners: usize,
    post_layout_hooks: usize,
    wakes: usize,
    needs_layout: bool,
    revision: u64,
}

fn run_cycles<P>(
    tree: &mut WidgetTree,
    root: WidgetId,
    total: usize,
    make: &impl Fn(usize) -> Vec<P>,
    mount: &impl Fn(&mut WidgetTree, WidgetId, Vec<P>) -> Built,
) -> CycleTotals {
    let mut totals = CycleTotals {
        config: 0.0,
        mount: 0.0,
        layout: 0.0,
        dismount: 0.0,
        layouts: 0,
        shapings: 0,
        nodes: 0,
        post_layout_listeners: 0,
        post_layout_hooks: 0,
        wakes: 0,
        needs_layout: false,
        revision: 0,
    };
    for _ in 0..CYCLES {
        let clock = Instant::now();
        let plan = make(total);
        totals.config += clock.elapsed().as_secs_f64() * 1_000_000.0;

        let clock = Instant::now();
        let mut built = mount(tree, root, plan);
        totals.mount += clock.elapsed().as_secs_f64() * 1_000_000.0;

        totals.nodes = tree.len();
        totals.post_layout_listeners = tree.post_layout_listener_count();
        totals.post_layout_hooks = tree.post_layout_hook_count();
        totals.needs_layout = tree.needs_layout(viewport());
        totals.revision = tree.revision();

        let shapings_before = tree.text_system().shaping_count();
        let clock = Instant::now();
        let computed = tree.compute_layout(root, viewport());
        totals.layout += clock.elapsed().as_secs_f64() * 1_000_000.0;
        totals.layouts += usize::from(computed);
        totals.shapings += (tree.text_system().shaping_count() - shapings_before) as usize;

        let clock = Instant::now();
        built.scope.dismount(tree);
        totals.dismount += clock.elapsed().as_secs_f64() * 1_000_000.0;
        assert_eq!(tree.len(), 1, "cada ciclo vuelve al baseline");
    }
    totals.wakes = tree.pending_wakes();
    totals
}

fn measure_cycles<P>(
    total: usize,
    make: impl Fn(usize) -> Vec<P>,
    mount: impl Fn(&mut WidgetTree, WidgetId, Vec<P>) -> Built,
) -> Report {
    for _ in 0..WARMUP {
        let Fixture { mut tree, root } = fixture();
        let _ = run_cycles(&mut tree, root, total, &make, &mount);
    }

    let mut config_samples = Vec::with_capacity(SAMPLES);
    let mut mount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_samples = Vec::with_capacity(SAMPLES);
    let mut dismount_samples = Vec::with_capacity(SAMPLES);
    let mut layout_count_samples = Vec::with_capacity(SAMPLES);
    let mut shaping_samples = Vec::with_capacity(SAMPLES);
    let mut nodes = 0;
    let mut post_layout_listeners = 0;
    let mut post_layout_hooks = 0;
    let mut wakes = 0;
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
        layout_count_samples.push((totals.layouts as f64 / cycles).round() as usize);
        shaping_samples.push((totals.shapings as f64 / cycles).round() as usize);
        nodes = totals.nodes;
        post_layout_listeners = totals.post_layout_listeners;
        post_layout_hooks = totals.post_layout_hooks;
        wakes = totals.wakes;
        needs_layout = totals.needs_layout;
        revision = totals.revision;
    }

    Report {
        config: timing_from(config_samples),
        mount: timing_from(mount_samples),
        layout: timing_from(layout_samples),
        event: None,
        update: None,
        dismount: timing_from(dismount_samples),
        nodes,
        scopes: 1,
        listeners: 0,
        post_layout_listeners,
        post_layout_hooks,
        layouts: median_usize(&layout_count_samples),
        shapings: median_usize(&shaping_samples),
        wakes,
        needs_layout,
        revision,
        // Memoria por ciclo representativo (ver nota de la tabla `memoria`).
        memory: measure_memory(total, &make, &mount),
    }
}

// ---------------------------------------------------------------------------
// Salida.
// ---------------------------------------------------------------------------

fn push_pair(rows: &mut Vec<Row>, scenario: String, classic: Report, composed: Report) {
    rows.push(Row {
        scenario: scenario.clone(),
        api: "clasica",
        report: classic,
    });
    rows.push(Row {
        scenario,
        api: "composicion",
        report: composed,
    });
}

fn run_cards(rows: &mut Vec<Row>, name: &str, total: usize, varied: bool) {
    let scenario = format!("{name}_{total}");
    validate_pair(
        &scenario,
        total,
        |n| make_cards(n, varied),
        mount_cards_classic,
        mount_cards_composed,
    );
    push_pair(
        rows,
        scenario,
        measure(total, |n| make_cards(n, varied), mount_cards_classic),
        measure(total, |n| make_cards(n, varied), mount_cards_composed),
    );
}

fn run_panels(rows: &mut Vec<Row>, total: usize) {
    let scenario = format!("slots_{total}");
    validate_pair(
        &scenario,
        total,
        make_panels,
        mount_panels_classic,
        mount_panels_composed,
    );
    push_pair(
        rows,
        scenario,
        measure(total, make_panels, mount_panels_classic),
        measure(total, make_panels, mount_panels_composed),
    );
}

fn run_counters(rows: &mut Vec<Row>, total: usize) {
    let scenario = format!("handles_{total}");
    validate_pair(
        &scenario,
        total,
        make_counters,
        mount_counters_classic,
        mount_counters_composed,
    );
    push_pair(
        rows,
        scenario,
        measure(total, make_counters, mount_counters_classic),
        measure(total, make_counters, mount_counters_composed),
    );
}

fn run_forms(rows: &mut Vec<Row>, total: usize) {
    let scenario = format!("form_{total}");
    validate_pair(
        &scenario,
        total,
        make_forms,
        mount_forms_classic,
        mount_forms_composed,
    );
    push_pair(
        rows,
        scenario,
        measure(total, make_forms, mount_forms_classic),
        measure(total, make_forms, mount_forms_composed),
    );
}

/// Escenario de trabajo real (una sola API: composición). `with_tree` elige el
/// handler; los dos escenarios resultantes NO son comparables entre sí.
fn run_event_real(rows: &mut Vec<EventRow>, kind: &str, total: usize, with_tree: bool) {
    let scenario = format!("{kind}_{total}");
    rows.push(EventRow {
        scenario,
        report: measure(total, make_fields, move |tree, root, plan| {
            mount_event_real_work(tree, root, plan, with_tree)
        }),
    });
}

/// Escenario del par controlado / sin handlers (una sola API: composición).
fn run_event_controlled(rows: &mut Vec<EventRow>, kind: &str, total: usize, handler: EventHandler) {
    let scenario = format!("{kind}_{total}");
    rows.push(EventRow {
        scenario,
        report: measure(total, make_fields, move |tree, root, plan| {
            mount_event_controlled(tree, root, plan, handler, None)
        }),
    });
}

fn run_text(rows: &mut Vec<Row>, kb: usize) {
    let scenario = format!("texto_{kb}KB");
    validate_pair(
        &scenario,
        1,
        |_| make_text_plan(kb),
        mount_text_classic,
        mount_text_composed,
    );
    push_pair(
        rows,
        scenario,
        measure(1, |_| make_text_plan(kb), mount_text_classic),
        measure(1, |_| make_text_plan(kb), mount_text_composed),
    );
}

fn run_layout(rows: &mut Vec<Row>, total: usize) {
    let scenario = format!("layout_{total}");
    validate_layout(total);
    push_pair(
        rows,
        scenario,
        measure(total, make_layout, mount_layout_classic),
        measure(total, make_layout, mount_layout_composed),
    );
}

fn run_cycle_scenario(rows: &mut Vec<Row>) {
    let scenario = format!("ciclos_x{CYCLES}");
    validate_pair(
        &scenario,
        1,
        |_| make_cycle(),
        mount_cycle_classic,
        mount_cycle_composed,
    );
    push_pair(
        rows,
        scenario,
        measure_cycles(1, |_| make_cycle(), mount_cycle_classic),
        measure_cycles(1, |_| make_cycle(), mount_cycle_composed),
    );
}

fn fmt_timing(timing: Option<Timing>) -> String {
    match timing {
        Some(timing) => format!(
            "{:.2} | {:.2} | {:.2}",
            timing.median, timing.p10, timing.p90
        ),
        None => String::from("— | — | —"),
    }
}

fn print_table(rows: &[Row]) {
    println!(
        "escenario | api | cfg_med | mount_med | mount_p10 | mount_p90 | layout_med | layout_p10 | layout_p90 | event_med | event_p10 | event_p90 | update_med | dismount_med | dismount_p10 | dismount_p90 | nodos | scopes | listeners | post_layout_listeners | post_layout_hooks | layouts | shapings | wakes | needs_layout | revision"
    );
    for row in rows {
        let report = &row.report;
        println!(
            "{} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}",
            row.scenario,
            row.api,
            report.config.median,
            report.mount.median,
            report.mount.p10,
            report.mount.p90,
            report.layout.median,
            report.layout.p10,
            report.layout.p90,
            fmt_timing(report.event),
            match report.update {
                Some(timing) => format!("{:.2}", timing.median),
                None => String::from("—"),
            },
            report.dismount.median,
            report.dismount.p10,
            report.dismount.p90,
            report.nodes,
            report.scopes,
            report.listeners,
            report.post_layout_listeners,
            report.post_layout_hooks,
            report.layouts,
            report.shapings,
            report.wakes,
            report.needs_layout,
            report.revision,
        );
    }
}

fn print_memory(rows: &[Row]) {
    println!(
        "\nmemoria (mediana de una pasada separada, tras el warmup; allocs = llamadas a alloc, reallocs = llamadas a realloc, bytes = tamaño solicitado):"
    );
    println!(
        "escenario | api | allocs_mount | reallocs_mount | bytes_mount | allocs_layout | reallocs_layout | bytes_layout | allocs_event | reallocs_event | bytes_event | allocs_dismount | reallocs_dismount | bytes_dismount"
    );
    for row in rows {
        let memory = &row.report.memory;
        let event = match memory.event {
            Some(event) => format!("{} | {} | {}", event.allocs, event.reallocs, event.bytes),
            None => String::from("— | — | —"),
        };
        println!(
            "{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}",
            row.scenario,
            row.api,
            memory.mount.allocs,
            memory.mount.reallocs,
            memory.mount.bytes,
            memory.layout.allocs,
            memory.layout.reallocs,
            memory.layout.bytes,
            event,
            memory.dismount.allocs,
            memory.dismount.reallocs,
            memory.dismount.bytes,
        );
    }
    println!(
        "nota: ciclos_x100 reporta memoria por ciclo; los escenarios de evento (evento_*) se reportan en la tabla dedicada `eventos (par controlado)`."
    );
}

fn percent_overhead(classic: f64, other: f64) -> f64 {
    if classic > 0.0 {
        (other - classic) / classic * 100.0
    } else {
        0.0
    }
}

fn fmt_overhead(classic: Option<f64>, other: Option<f64>) -> String {
    match (classic, other) {
        (Some(classic), Some(other)) => format!("{:.2}", percent_overhead(classic, other)),
        _ => String::from("—"),
    }
}

fn print_overhead(rows: &[Row]) {
    println!("\noverhead de composicion vs clasica (%):");
    println!("escenario | comp_mount_% | comp_layout_% | comp_event_% | comp_dismount_%");
    for pair in rows.chunks(2) {
        if let [classic, composed] = pair {
            println!(
                "{} | {:.2} | {:.2} | {} | {:.2}",
                classic.scenario,
                percent_overhead(classic.report.mount.median, composed.report.mount.median),
                percent_overhead(classic.report.layout.median, composed.report.layout.median),
                fmt_overhead(
                    classic.report.event.map(|timing| timing.median),
                    composed.report.event.map(|timing| timing.median),
                ),
                percent_overhead(
                    classic.report.dismount.median,
                    composed.report.dismount.median
                ),
            );
        }
    }
}

fn fmt_delta_overhead(
    classic: Option<AllocDelta>,
    composed: Option<AllocDelta>,
    metric: fn(&AllocDelta) -> usize,
) -> String {
    match (classic, composed) {
        (Some(classic), Some(composed)) => format!(
            "{:.2}",
            percent_overhead(metric(&classic) as f64, metric(&composed) as f64)
        ),
        _ => String::from("—"),
    }
}

fn print_memory_overhead(rows: &[Row]) {
    println!("\noverhead de memoria de composicion vs clasica (%):");
    println!(
        "escenario | allocs_mount_% | bytes_mount_% | allocs_layout_% | bytes_layout_% | allocs_event_% | bytes_event_% | allocs_dismount_% | bytes_dismount_%"
    );
    for pair in rows.chunks(2) {
        if let [classic, composed] = pair {
            let c = &classic.report.memory;
            let o = &composed.report.memory;
            println!(
                "{} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} | {:.2} | {:.2}",
                classic.scenario,
                percent_overhead(c.mount.allocs as f64, o.mount.allocs as f64),
                percent_overhead(c.mount.bytes as f64, o.mount.bytes as f64),
                percent_overhead(c.layout.allocs as f64, o.layout.allocs as f64),
                percent_overhead(c.layout.bytes as f64, o.layout.bytes as f64),
                fmt_delta_overhead(c.event, o.event, |delta| delta.allocs),
                fmt_delta_overhead(c.event, o.event, |delta| delta.bytes),
                percent_overhead(c.dismount.allocs as f64, o.dismount.allocs as f64),
                percent_overhead(c.dismount.bytes as f64, o.dismount.bytes as f64),
            );
        }
    }
}

fn fmt_event_timing(timing: Option<Timing>) -> String {
    match timing {
        Some(timing) => format!(
            "{:.2} | {:.2} | {:.2}",
            timing.median, timing.p10, timing.p90
        ),
        None => String::from("— | — | —"),
    }
}

fn fmt_event_memory(memory: Option<AllocDelta>) -> String {
    match memory {
        Some(delta) => format!("{} | {} | {}", delta.allocs, delta.reallocs, delta.bytes),
        None => String::from("— | — | —"),
    }
}

fn find_event_row<'a>(rows: &'a [EventRow], scenario: &str) -> Option<&'a EventRow> {
    rows.iter().find(|row| row.scenario.as_str() == scenario)
}

/// Devuelve `A - B` (diferencia absoluta) y el porcentaje relativo a `B`.
fn signed_delta(a: f64, b: f64) -> (f64, f64) {
    let absolute = a - b;
    let percent = if b != 0.0 { absolute / b * 100.0 } else { 0.0 };
    (absolute, percent)
}

/// Variante entera para contadores de asignaciones/bytes: `A - B` y el
/// porcentaje relativo a `B`.
fn signed_count_delta(a: i64, b: i64) -> (i64, f64) {
    let absolute = a - b;
    let percent = if b != 0 {
        absolute as f64 / b as f64 * 100.0
    } else {
        0.0
    };
    (absolute, percent)
}

/// Imprime una diferencia `A - B` con valor absoluto y porcentaje relativo a
/// `B` para tiempos y contadores de memoria del evento.
fn print_event_difference(rows: &[EventRow], label: &str, a: &str, b: &str) {
    let (a_row, b_row) = match (find_event_row(rows, a), find_event_row(rows, b)) {
        (Some(a_row), Some(b_row)) => (a_row, b_row),
        _ => {
            println!("diferencia {label}: —");
            return;
        }
    };

    let mut parts = Vec::new();
    match (a_row.report.event, b_row.report.event) {
        (Some(event_a), Some(event_b)) => {
            for (name, x, y) in [
                ("event_med", event_a.median, event_b.median),
                ("p10", event_a.p10, event_b.p10),
                ("p90", event_a.p90, event_b.p90),
            ] {
                let (absolute, percent) = signed_delta(x, y);
                parts.push(format!("{name} {absolute:+.2} µs ({percent:+.2}%)"));
            }
        }
        _ => parts.push(String::from("timing —")),
    }
    match (a_row.report.memory.event, b_row.report.memory.event) {
        (Some(mem_a), Some(mem_b)) => {
            for (name, x, y) in [
                ("allocs", mem_a.allocs as i64, mem_b.allocs as i64),
                ("reallocs", mem_a.reallocs as i64, mem_b.reallocs as i64),
                ("bytes", mem_a.bytes as i64, mem_b.bytes as i64),
            ] {
                let (absolute, percent) = signed_count_delta(x, y);
                parts.push(format!("{name} {absolute:+} ({percent:+.2}%)"));
            }
        }
        _ => parts.push(String::from("memoria —")),
    }
    println!("diferencia {label}: {}", parts.join(" | "));
}

fn print_events(rows: &[EventRow]) {
    println!(
        "\neventos (par controlado): una sola API (composición/builders) en todos los escenarios; mismo texto inicial, mismo evento (una tecla por `invoke_on_key`), 50 editores, mismo layout previo y ningún otro handler. Tiempos en µs (mediana/p10/p90); memoria del evento en pasada separada."
    );
    println!(
        "nota: evento_trabajo_real_clasico_50 y evento_trabajo_real_arbol_50 hacen trabajo distinto (contador frente a copiar texto/actualizar etiqueta): NO son comparables entre sí."
    );
    println!(
        "escenario | event_med | event_p10 | event_p90 | allocs_event | reallocs_event | bytes_event"
    );
    for row in rows {
        println!(
            "{} | {} | {}",
            row.scenario,
            fmt_event_timing(row.report.event),
            fmt_event_memory(row.report.memory.event),
        );
    }
    print_event_difference(
        rows,
        "ctrl_arbol - ctrl_clasico",
        "evento_ctrl_arbol_50",
        "evento_ctrl_clasico_50",
    );
    print_event_difference(
        rows,
        "ctrl_clasico - sin_handlers",
        "evento_ctrl_clasico_50",
        "evento_sin_handlers_50",
    );
}

fn print_sizes() {
    println!(
        "\nsize_of bytes: ContainerProps={} TextHandle={}",
        std::mem::size_of::<ContainerProps>(),
        std::mem::size_of::<TextHandle>(),
    );
}

fn print_not_measured() {
    println!("\nno medido (motivo):");
    println!(
        "- clones de String: no distinguibles de otras asignaciones sin instrumentación de engine/ui"
    );
    println!(
        "- listeners internos generales (Change/Component/foco/teclado de editores): no medido — requiere API de engine; `WidgetTree::listener_count` es pub(crate)"
    );
    println!(
        "- solo se miden los contadores públicos post-layout: post_layout_listener_count() y post_layout_hook_count()"
    );
    println!(
        "- GPU y validación visual: bench headless, requiere instrumentación del renderer fuera del alcance 2C"
    );
}

fn run_benchmark() {
    let revision = std::env::var("BENCH_REV")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| String::from("desconocida"));
    println!("revisión base | {revision}");
    println!(
        "plataforma | {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!(
        "WARMUP={WARMUP} SAMPLES={SAMPLES} CYCLES={CYCLES}; tiempos en µs (mediana/p10/p90); layouts = pasadas efectivas de compute_layout; shapings = incrementos de text_system().shaping_count(); wakes = pending_wakes() tras el dismount; memoria en pasada separada (global_allocator con AtomicU64 relaxed, mismo coste en ambas variantes)"
    );

    validate_event_counters();

    let mut rows = Vec::new();
    run_cards(&mut rows, "func", 100, false);
    run_cards(&mut rows, "func", 1_000, false);
    run_cards(&mut rows, "props", 100, true);
    run_cards(&mut rows, "props", 1_000, true);
    run_panels(&mut rows, 100);
    run_panels(&mut rows, 1_000);
    run_counters(&mut rows, 100);
    run_counters(&mut rows, 1_000);
    run_forms(&mut rows, 10);
    run_forms(&mut rows, 50);
    run_text(&mut rows, 1);
    run_text(&mut rows, 10);
    run_text(&mut rows, 50);
    run_layout(&mut rows, 60);
    run_cycle_scenario(&mut rows);

    let mut event_rows = Vec::new();
    run_event_real(
        &mut event_rows,
        "evento_trabajo_real_clasico",
        EVENT_FIELDS,
        false,
    );
    run_event_real(
        &mut event_rows,
        "evento_trabajo_real_arbol",
        EVENT_FIELDS,
        true,
    );
    run_event_controlled(
        &mut event_rows,
        "evento_ctrl_clasico",
        EVENT_FIELDS,
        EventHandler::Classic,
    );
    run_event_controlled(
        &mut event_rows,
        "evento_ctrl_arbol",
        EVENT_FIELDS,
        EventHandler::Tree,
    );
    run_event_controlled(
        &mut event_rows,
        "evento_sin_handlers",
        EVENT_FIELDS,
        EventHandler::None,
    );

    print_table(&rows);
    print_overhead(&rows);
    print_memory(&rows);
    print_memory_overhead(&rows);
    print_events(&event_rows);
    print_sizes();
    print_not_measured();
}

#[cfg(test)]
fn validate_event_dispatch() {
    for handler in [
        EventHandler::None,
        EventHandler::Classic,
        EventHandler::Tree,
    ] {
        let mut fixture = fixture();
        let mut built = mount_event_controlled(
            &mut fixture.tree,
            fixture.root,
            make_fields(3),
            handler,
            None,
        );
        let target = built.event_target.expect("campo de evento");
        assert!(
            fixture.tree.invoke_on_key(target, &key_char('a')),
            "el evento Change debe consumirse"
        );
        built.scope.dismount(&mut fixture.tree);
    }
    let mut fixture = fixture();
    let built = mount_text_composed(&mut fixture.tree, fixture.root, make_text_plan(1));
    let target = built.event_target.expect("área de evento");
    assert!(
        fixture.tree.invoke_on_key(target, &key_char('a')),
        "el evento del TextArea debe consumirse"
    );
}

#[cfg(test)]
fn validate_allocator_counter() {
    let before = alloc_snapshot();
    let payload = black_box(vec![0_u8; 4096]);
    let delta = alloc_snapshot().since(before);
    assert!(delta.allocs >= 1, "el allocator debe contar allocaciones");
    assert!(
        delta.bytes >= payload.len(),
        "el allocator debe contar los bytes solicitados"
    );
}

#[cfg(test)]
fn validate_all() {
    validate_allocator_counter();
    validate_event_dispatch();
    validate_event_counters();
    validate_pair(
        "func",
        3,
        |n| make_cards(n, false),
        mount_cards_classic,
        mount_cards_composed,
    );
    validate_pair(
        "props",
        3,
        |n| make_cards(n, true),
        mount_cards_classic,
        mount_cards_composed,
    );
    validate_pair(
        "slots",
        3,
        make_panels,
        mount_panels_classic,
        mount_panels_composed,
    );
    validate_pair(
        "handles",
        3,
        make_counters,
        mount_counters_classic,
        mount_counters_composed,
    );
    validate_pair(
        "form",
        2,
        make_forms,
        mount_forms_classic,
        mount_forms_composed,
    );
    validate_pair(
        "texto",
        1,
        |_| make_text_plan(1),
        mount_text_classic,
        mount_text_composed,
    );
    validate_layout(6);
    validate_pair(
        "ciclo",
        1,
        |_| make_cycle(),
        mount_cycle_classic,
        mount_cycle_composed,
    );
}

fn main() {
    run_benchmark();
}

/// Entrada de test del example: `cargo test --release -p ui --example bench_2c`.
#[cfg(test)]
mod tests {
    #[test]
    fn bench_2c_smoke() {
        super::validate_all();
    }

    #[test]
    fn diferencia_eventos_usa_a_menos_b() {
        // A = 37, B = 36: la tabla debe mostrar +1 y +2.78 % (relativo a B).
        let (absolute, percent) = super::signed_count_delta(37, 36);
        assert_eq!(absolute, 1, "A - B debe ser positivo");
        assert!(
            (percent - 100.0 / 36.0).abs() < 1e-9,
            "el porcentaje debe ser relativo a B"
        );
        assert_eq!(format!("{absolute:+} ({percent:+.2}%)"), "+1 (+2.78%)");
    }
}
