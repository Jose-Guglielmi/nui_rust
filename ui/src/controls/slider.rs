//! `Slider`: control de rango `f32` con foco, teclado y arrastre.
//!
//! El valor es controlado por una [`Signal<f32>`]. `min`/`max` se normalizan
//! para que el rango sea finito y ascendente; `step: Some(n)` cuantiza desde
//! `min` al paso más cercano. Sin `step`, el puntero es continuo y las flechas
//! usan el 1 % del rango (o `1` si el rango es degenerado). La semántica
//! AccessKit publica el valor y límites numéricos, además de `Increment`,
//! `Decrement` y `SetValue`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::drag::{DragInfo, DragPhase};
use engine::keyboard::{EngineKey, KeyInfo};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore, SemanticsHandle};
use engine::state::{Signal, bind_with_fn};
use engine::taffy::prelude::{Size, auto, length};
use engine::taffy::{LengthPercentageAuto, Position, Rect, Style};
use engine::tree::{Paint, TreeId, WidgetId, WidgetTree};
use engine::{ListenerId, ListenerPhase};

use crate::compose::{ContainerProps, TreeHandle, mount_container};
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::tree_identity::same_tree;

const DEFAULT_WIDTH: f32 = 200.0;
const TRACK_HEIGHT: f32 = 4.0;
const THUMB_SIZE: f32 = 16.0;
const CONTROL_HEIGHT: f32 = 24.0;
const TRACK_COLOR: [f32; 4] = [0.27, 0.32, 0.42, 1.0];
const ACTIVE_COLOR: [f32; 4] = [0.13, 0.58, 0.93, 1.0];
const FOCUSED_COLOR: [f32; 4] = [0.36, 0.76, 1.0, 1.0];
const THUMB_COLOR: [f32; 4] = [0.98, 0.99, 1.0, 1.0];

type ChangeCallback = Box<dyn FnMut(f32) + 'static>;
type ChangeSlot = Rc<RefCell<Option<ChangeCallback>>>;

#[derive(Clone, Copy)]
struct SliderConfig {
    min: f32,
    max: f32,
    step: Option<f32>,
    width: f32,
}

fn config_snapshot(config: &Mutex<SliderConfig>) -> SliderConfig {
    *config
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn label_snapshot(label: &Mutex<String>) -> String {
    label
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Parámetros de montaje del slider controlado.
pub struct SliderProps {
    /// Nombre accesible. No se pinta como texto junto al control.
    pub label: String,
    /// Límite inferior.
    pub min: f32,
    /// Límite superior.
    pub max: f32,
    /// Cuantización opcional anclada en `min`.
    pub step: Option<f32>,
    /// Ancho lógico del control; valores no finitos o no positivos usan 200 px.
    pub width: f32,
    /// Señal controlada con el valor vigente.
    pub value: Signal<f32>,
    /// Callback tras un cambio efectivo originado por el control.
    pub on_change: Option<Box<dyn FnMut(f32) + 'static>>,
}

/// Handle de un slider montado.
pub struct SliderHandle {
    id: WidgetId,
    tree: TreeId,
    track_id: WidgetId,
    fill_id: WidgetId,
    thumb_id: WidgetId,
    label: Arc<Mutex<String>>,
    config: Arc<Mutex<SliderConfig>>,
    value: Signal<f32>,
    on_change: ChangeSlot,
    semantics: Option<SemanticsHandle>,
    alive: Rc<Cell<bool>>,
    #[allow(dead_code)]
    listeners: Vec<ListenerId>,
}

impl TreeHandle for SliderHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl SliderHandle {
    fn tree_matches(&self, tree: &WidgetTree) -> bool {
        self.alive.get() && self.id != WidgetId::dangling() && same_tree(self.tree, tree)
    }

    /// Id del nodo raíz enfocable.
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Valor vigente, limitado al rango y cuantizado si hay `step`.
    #[must_use]
    pub fn value(&self) -> f32 {
        self.value.get()
    }

    /// Límites normalizados del rango.
    #[must_use]
    pub fn range(&self) -> [f32; 2] {
        let config = config_snapshot(&self.config);
        [config.min, config.max]
    }

    /// Cambia el rango y el paso sin reemplazar el control montado.
    pub fn set_range(&mut self, tree: &mut WidgetTree, min: f32, max: f32, step: Option<f32>) {
        if !self.tree_matches(tree) {
            return;
        }
        let (min, max) = normalize_range(min, max);
        let step = normalize_step(step);
        let mut config = config_snapshot(&self.config);
        config.min = min;
        config.max = max;
        config.step = step;
        *self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;

        let value = snap_value(self.value.get(), min, max, step);
        self.value.set(value);
        apply_slider_visual(
            tree,
            self.track_id,
            self.fill_id,
            self.thumb_id,
            value,
            min,
            max,
            config.width,
            tree.has_focus_within(self.id),
        );
        if let Some(semantics) = &self.semantics {
            semantics.set_semantic(
                self.id,
                slider_semantic_info(&label_snapshot(&self.label), value, min, max, step),
            );
        }
    }

    /// Actualiza el nombre accesible sin reemplazar el control montado.
    pub fn set_accessible_label(&mut self, label: impl Into<String>) {
        let label = label.into();
        *self
            .label
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = label.clone();
        if self.alive.get() {
            let config = config_snapshot(&self.config);
            if let Some(semantics) = &self.semantics {
                semantics.set_semantic(
                    self.id,
                    slider_semantic_info(&label, self.value(), config.min, config.max, config.step),
                );
            }
        }
    }

    /// Cambia el valor por la misma ruta que puntero, teclado y accesibilidad.
    pub fn set_value(&mut self, next: f32) {
        if self.alive.get() {
            let config = config_snapshot(&self.config);
            perform_set(
                &self.value,
                snap_value(next, config.min, config.max, config.step),
                &self.on_change,
                self.semantics.as_ref(),
                self.id,
                &label_snapshot(&self.label),
                config.min,
                config.max,
                config.step,
            );
        }
    }

    /// Incrementa un paso de teclado/accesibilidad.
    pub fn increment(&mut self) {
        let config = config_snapshot(&self.config);
        self.set_value(self.value() + effective_step(config.min, config.max, config.step));
    }

    /// Decrementa un paso de teclado/accesibilidad.
    pub fn decrement(&mut self) {
        let config = config_snapshot(&self.config);
        self.set_value(self.value() - effective_step(config.min, config.max, config.step));
    }

    /// Actualiza el ancho visual sin reemplazar el control.
    pub fn set_width(&mut self, tree: &mut WidgetTree, width: f32) {
        if !self.tree_matches(tree) || !width.is_finite() || width <= 0.0 {
            return;
        }
        let mut config = config_snapshot(&self.config);
        if (config.width - width).abs() <= f32::EPSILON {
            return;
        }
        config.width = width;
        *self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
        if tree.contains(self.id) {
            let mut style = tree.style(self.id).clone();
            style.size.width = length(width);
            tree.set_style(self.id, style);
            apply_slider_visual(
                tree,
                self.track_id,
                self.fill_id,
                self.thumb_id,
                self.value(),
                config.min,
                config.max,
                config.width,
                tree.has_focus_within(self.id),
            );
        }
    }

    /// Publica rol, etiqueta, valor y rango del slider.
    pub fn describe_semantics(&self, store: &mut SemanticStore) {
        if self.alive.get() {
            let config = config_snapshot(&self.config);
            store.set_semantic(
                self.id,
                slider_semantic_info(
                    &label_snapshot(&self.label),
                    self.value(),
                    config.min,
                    config.max,
                    config.step,
                ),
            );
        }
    }

    /// Aplica foco visual al rail y al thumb.
    pub fn set_focus_visible(&self, tree: &mut WidgetTree, focused: bool) {
        if self.tree_matches(tree) {
            let config = config_snapshot(&self.config);
            apply_slider_visual(
                tree,
                self.track_id,
                self.fill_id,
                self.thumb_id,
                self.value(),
                config.min,
                config.max,
                config.width,
                focused,
            );
        }
    }
}

/// Monta un slider controlado por la señal de `props.value`.
#[must_use]
pub fn mount_slider(
    tree: &mut WidgetTree,
    scope: &Scope,
    _ctx: &ContextStore,
    parent: Option<WidgetId>,
    mut props: SliderProps,
) -> SliderHandle {
    let (min, max) = normalize_range(props.min, props.max);
    let step = normalize_step(props.step);
    let width = if props.width.is_finite() && props.width > 0.0 {
        props.width
    } else {
        DEFAULT_WIDTH
    };
    let config = Arc::new(Mutex::new(SliderConfig {
        min,
        max,
        step,
        width,
    }));
    let label = Arc::new(Mutex::new(props.label.clone()));
    let semantics = _ctx.resolve::<SemanticsHandle>().ok();
    let alive = Rc::new(Cell::new(true));
    let changes: ChangeSlot = Rc::new(RefCell::new(props.on_change.take()));
    let value = props.value.clone();
    let initial_value = snap_value(value.get(), min, max, step);
    if (initial_value - value.get()).abs() > f32::EPSILON {
        value.set(initial_value);
    }

    if scope.disposed() || scope.bind(tree).is_err() {
        return SliderHandle {
            id: WidgetId::dangling(),
            tree: tree.id(),
            track_id: WidgetId::dangling(),
            fill_id: WidgetId::dangling(),
            thumb_id: WidgetId::dangling(),
            label,
            config,
            value,
            on_change: changes,
            semantics,
            alive: Rc::new(Cell::new(false)),
            listeners: Vec::new(),
        };
    }

    let outer = mount_container(
        tree,
        scope,
        parent,
        ContainerProps::new(Style {
            position: Position::Relative,
            size: Size {
                width: length(width),
                height: length(CONTROL_HEIGHT),
            },
            ..Style::default()
        }),
    );
    let id = outer.id();
    tree.set_focusable(id, true);

    let track = mount_container(
        tree,
        scope,
        Some(id),
        ContainerProps::new(Style {
            position: Position::Absolute,
            inset: Rect {
                left: LengthPercentageAuto::length(THUMB_SIZE * 0.5),
                top: LengthPercentageAuto::length((CONTROL_HEIGHT - TRACK_HEIGHT) * 0.5),
                right: LengthPercentageAuto::length(THUMB_SIZE * 0.5),
                bottom: LengthPercentageAuto::auto(),
            },
            size: Size {
                width: auto(),
                height: length(TRACK_HEIGHT),
            },
            ..Style::default()
        }),
    );
    let track_id = track.id();
    tree.set_paint(track_id, Paint::Solid { color: TRACK_COLOR });
    tree.set_corner_radius(track_id, TRACK_HEIGHT * 0.5);

    let fill = mount_container(
        tree,
        scope,
        Some(track_id),
        ContainerProps::new(Style {
            position: Position::Absolute,
            inset: Rect {
                left: LengthPercentageAuto::length(0.0),
                top: LengthPercentageAuto::length(0.0),
                right: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::auto(),
            },
            size: Size {
                width: length(0.0),
                height: length(TRACK_HEIGHT),
            },
            ..Style::default()
        }),
    );
    let fill_id = fill.id();
    tree.set_paint(
        fill_id,
        Paint::Solid {
            color: ACTIVE_COLOR,
        },
    );
    tree.set_corner_radius(fill_id, TRACK_HEIGHT * 0.5);
    tree.set_children(track_id, &[fill_id]);

    let thumb = mount_container(
        tree,
        scope,
        Some(id),
        ContainerProps::new(Style {
            position: Position::Absolute,
            inset: Rect {
                left: LengthPercentageAuto::length(0.0),
                top: LengthPercentageAuto::length((CONTROL_HEIGHT - THUMB_SIZE) * 0.5),
                right: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::auto(),
            },
            size: Size {
                width: length(THUMB_SIZE),
                height: length(THUMB_SIZE),
            },
            ..Style::default()
        }),
    );
    let thumb_id = thumb.id();
    tree.set_paint(thumb_id, Paint::Solid { color: THUMB_COLOR });
    tree.set_corner_radius(thumb_id, THUMB_SIZE * 0.5);
    tree.set_children(id, &[track_id, thumb_id]);

    apply_slider_visual(
        tree,
        track_id,
        fill_id,
        thumb_id,
        initial_value,
        min,
        max,
        width,
        false,
    );

    let focus = Arc::new(AtomicBool::new(false));
    let focus_binding = Arc::clone(&focus);
    let binding_semantics = semantics.as_ref().map(SemanticsHandle::update_sink);
    let binding_label = Arc::clone(&label);
    let binding_config = Arc::clone(&config);
    let binding_value = value.clone();
    let binding = bind_with_fn(tree, id, &value, move |tree, _widget, next| {
        let config = config_snapshot(&binding_config);
        let normalized = snap_value(*next, config.min, config.max, config.step);
        apply_slider_visual(
            tree,
            track_id,
            fill_id,
            thumb_id,
            normalized,
            config.min,
            config.max,
            config.width,
            focus_binding.load(Ordering::Relaxed),
        );
        if let Some(semantics) = &binding_semantics {
            semantics.set_semantic(
                id,
                slider_semantic_info(
                    &label_snapshot(&binding_label),
                    normalized,
                    config.min,
                    config.max,
                    config.step,
                ),
            );
        }
        if (normalized - *next).abs() > f32::EPSILON {
            binding_value.set(normalized);
        }
    });
    scope.on_cleanup(move || {
        let _ = binding.cancel();
    });

    let mut listeners = Vec::with_capacity(8);

    let click_value = value.clone();
    let click_changes = Rc::clone(&changes);
    let click_semantics = semantics.clone();
    let click_label = Arc::clone(&label);
    let click_config = Arc::clone(&config);
    listeners.push(scope.own_listener(tree.add_click_at_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |tree, widget, position| {
            let config = config_snapshot(&click_config);
            set_from_pointer(
                tree,
                widget,
                position,
                &click_value,
                &click_changes,
                click_semantics.as_ref(),
                &label_snapshot(&click_label),
                config.min,
                config.max,
                config.step,
            );
        }),
    )));

    for is_touch in [false, true] {
        let drag_value = value.clone();
        let drag_changes = Rc::clone(&changes);
        let drag_semantics = semantics.clone();
        let drag_label = Arc::clone(&label);
        let drag_config = Arc::clone(&config);
        let listener = if is_touch {
            tree.add_touch_drag_listener_with_phase(
                id,
                ListenerPhase::Component,
                Box::new(move |tree, info: &DragInfo| {
                    if matches!(
                        info.phase,
                        DragPhase::Started | DragPhase::Moved | DragPhase::Ended
                    ) {
                        let config = config_snapshot(&drag_config);
                        set_from_pointer(
                            tree,
                            id,
                            info.position,
                            &drag_value,
                            &drag_changes,
                            drag_semantics.as_ref(),
                            &label_snapshot(&drag_label),
                            config.min,
                            config.max,
                            config.step,
                        );
                    }
                }),
            )
        } else {
            let drag_value = value.clone();
            let drag_changes = Rc::clone(&changes);
            let drag_semantics = semantics.clone();
            let drag_label = Arc::clone(&label);
            let drag_config = Arc::clone(&config);
            tree.add_drag_listener_with_phase(
                id,
                ListenerPhase::Component,
                Box::new(move |tree, info: &DragInfo| {
                    if matches!(
                        info.phase,
                        DragPhase::Started | DragPhase::Moved | DragPhase::Ended
                    ) {
                        let config = config_snapshot(&drag_config);
                        set_from_pointer(
                            tree,
                            id,
                            info.position,
                            &drag_value,
                            &drag_changes,
                            drag_semantics.as_ref(),
                            &label_snapshot(&drag_label),
                            config.min,
                            config.max,
                            config.step,
                        );
                    }
                }),
            )
        };
        listeners.push(scope.own_listener(listener));
    }

    let key_value = value.clone();
    let key_changes = Rc::clone(&changes);
    let key_semantics = semantics.clone();
    let key_label = Arc::clone(&label);
    let key_config = Arc::clone(&config);
    listeners.push(scope.own_listener(tree.add_key_handler(
        id,
        Box::new(move |tree, info: &KeyInfo| {
            if tree.focused() != Some(id) {
                return false;
            }
            let config = config_snapshot(&key_config);
            let increment = effective_step(config.min, config.max, config.step);
            let next = match info.key {
                EngineKey::ArrowRight | EngineKey::ArrowUp => key_value.get() + increment,
                EngineKey::ArrowLeft | EngineKey::ArrowDown => key_value.get() - increment,
                EngineKey::Home => config.min,
                EngineKey::End => config.max,
                _ => return false,
            };
            perform_set(
                &key_value,
                snap_value(next, config.min, config.max, config.step),
                &key_changes,
                key_semantics.as_ref(),
                id,
                &label_snapshot(&key_label),
                config.min,
                config.max,
                config.step,
            );
            true
        }),
    )));

    let change_value = value.clone();
    let change_changes = Rc::clone(&changes);
    let change_semantics = semantics.clone();
    let change_label = Arc::clone(&label);
    let change_config = Arc::clone(&config);
    listeners.push(scope.own_listener(tree.add_change_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |_tree, widget, raw| {
            if let Ok(next) = raw.parse::<f32>() {
                let config = config_snapshot(&change_config);
                perform_set(
                    &change_value,
                    snap_value(next, config.min, config.max, config.step),
                    &change_changes,
                    change_semantics.as_ref(),
                    widget,
                    &label_snapshot(&change_label),
                    config.min,
                    config.max,
                    config.step,
                );
            }
        }),
    )));

    for is_focus in [true, false] {
        let focus = Arc::clone(&focus);
        let value = value.clone();
        let config = Arc::clone(&config);
        let add = if is_focus {
            tree.add_focus_listener_with_phase(
                id,
                ListenerPhase::Component,
                Box::new(move |tree, _| {
                    focus.store(true, Ordering::Relaxed);
                    let config = config_snapshot(&config);
                    apply_slider_visual(
                        tree,
                        track_id,
                        fill_id,
                        thumb_id,
                        value.get(),
                        config.min,
                        config.max,
                        config.width,
                        true,
                    );
                }),
            )
        } else {
            tree.add_blur_listener_with_phase(
                id,
                ListenerPhase::Component,
                Box::new(move |tree, _| {
                    focus.store(false, Ordering::Relaxed);
                    let config = config_snapshot(&config);
                    apply_slider_visual(
                        tree,
                        track_id,
                        fill_id,
                        thumb_id,
                        value.get(),
                        config.min,
                        config.max,
                        config.width,
                        false,
                    );
                }),
            )
        };
        listeners.push(scope.own_listener(add));
    }

    if let Some(semantics) = &semantics {
        semantics.set_semantic(
            id,
            slider_semantic_info(&label_snapshot(&label), initial_value, min, max, step),
        );
    }

    let alive_cleanup = Rc::clone(&alive);
    scope.on_cleanup(move || alive_cleanup.set(false));

    SliderHandle {
        id,
        tree: tree.id(),
        track_id,
        fill_id,
        thumb_id,
        label,
        config,
        value,
        on_change: changes,
        semantics,
        alive,
        listeners,
    }
}

fn normalize_range(min: f32, max: f32) -> (f32, f32) {
    let min = if min.is_finite() { min } else { 0.0 };
    let max = if max.is_finite() { max } else { 100.0 };
    if min <= max { (min, max) } else { (max, min) }
}

fn normalize_step(step: Option<f32>) -> Option<f32> {
    step.filter(|value| value.is_finite() && *value > 0.0)
}

fn effective_step(min: f32, max: f32, step: Option<f32>) -> f32 {
    normalize_step(step).unwrap_or_else(|| {
        let span = max - min;
        if span.is_finite() && span > 0.0 {
            span / 100.0
        } else {
            1.0
        }
    })
}

/// Limita al rango y, si hay paso, ajusta al múltiplo más cercano desde `min`.
#[must_use]
pub fn snap_value(value: f32, min: f32, max: f32, step: Option<f32>) -> f32 {
    let (min, max) = normalize_range(min, max);
    if !value.is_finite() {
        return min;
    }
    let clamped = value.clamp(min, max);
    let Some(step) = normalize_step(step) else {
        return clamped;
    };
    let steps = ((f64::from(clamped) - f64::from(min)) / f64::from(step)).round();
    let snapped = f64::from(min) + steps * f64::from(step);
    if !snapped.is_finite() {
        return clamped;
    }
    (snapped as f32).clamp(min, max)
}

fn slider_semantic_info(
    label: &str,
    value: f32,
    min: f32,
    max: f32,
    step: Option<f32>,
) -> SemanticInfo {
    SemanticInfo::new(SemanticRole::Slider, label).with_numeric_range(
        f64::from(snap_value(value, min, max, step)),
        f64::from(min),
        f64::from(max),
        f64::from(effective_step(min, max, step)),
    )
}

#[allow(clippy::too_many_arguments)]
fn perform_set(
    value: &Signal<f32>,
    next: f32,
    changes: &ChangeSlot,
    semantics: Option<&SemanticsHandle>,
    id: WidgetId,
    label: &str,
    min: f32,
    max: f32,
    step: Option<f32>,
) {
    let next = snap_value(next, min, max, step);
    if value.set(next) {
        if let Some(semantics) = semantics {
            semantics.set_semantic(id, slider_semantic_info(label, next, min, max, step));
        }
        let mut slot = changes.borrow_mut().take();
        if let Some(callback) = slot.as_mut() {
            callback(next);
        }
        *changes.borrow_mut() = slot;
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_slider_visual(
    tree: &mut WidgetTree,
    track: WidgetId,
    fill: WidgetId,
    thumb: WidgetId,
    value: f32,
    min: f32,
    max: f32,
    width: f32,
    focused: bool,
) {
    let travel = (width - THUMB_SIZE).max(0.0);
    let fraction = if max > min {
        ((snap_value(value, min, max, None) - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if tree.contains(track) {
        tree.set_paint(track, Paint::Solid { color: TRACK_COLOR });
    }
    if tree.contains(fill) {
        let mut style = tree.style(fill).clone();
        style.size.width = length(travel * fraction);
        tree.set_style(fill, style);
        tree.set_paint(
            fill,
            Paint::Solid {
                color: if focused { FOCUSED_COLOR } else { ACTIVE_COLOR },
            },
        );
    }
    if tree.contains(thumb) {
        let mut style = tree.style(thumb).clone();
        style.inset.left = LengthPercentageAuto::length(travel * fraction);
        tree.set_style(thumb, style);
        tree.set_paint(
            thumb,
            Paint::Solid {
                color: if focused {
                    [1.0, 1.0, 1.0, 1.0]
                } else {
                    THUMB_COLOR
                },
            },
        );
    }
}

fn widget_absolute_rect(tree: &WidgetTree, id: WidgetId) -> Option<[f32; 4]> {
    let size = tree
        .layout(id)
        .map(|layout| [layout.size.width, layout.size.height])?;
    let mut origin = [0.0, 0.0];
    let mut current = Some(id);
    while let Some(widget) = current {
        let layout = tree.layout(widget)?;
        origin[0] += layout.location.x;
        origin[1] += layout.location.y;
        if let Some(parent) = tree.parent(widget)
            && tree.scrollable(parent)
        {
            let offset = tree.scroll_offset(parent);
            origin[0] -= offset[0];
            origin[1] -= offset[1];
        }
        current = tree.parent(widget);
    }
    Some([origin[0], origin[1], size[0], size[1]])
}

#[allow(clippy::too_many_arguments)]
fn set_from_pointer(
    tree: &mut WidgetTree,
    widget: WidgetId,
    position: [f32; 2],
    value: &Signal<f32>,
    changes: &ChangeSlot,
    semantics: Option<&SemanticsHandle>,
    label: &str,
    min: f32,
    max: f32,
    step: Option<f32>,
) {
    let Some([left, _top, width, _height]) = widget_absolute_rect(tree, widget) else {
        return;
    };
    let travel = (width - THUMB_SIZE).max(0.0);
    let fraction = if travel > 0.0 {
        ((position[0] - left - THUMB_SIZE * 0.5) / travel).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let next = min + (max - min) * fraction;
    perform_set(
        value,
        snap_value(next, min, max, step),
        changes,
        semantics,
        widget,
        label,
        min,
        max,
        step,
    );
}

#[cfg(test)]
mod tests {
    use engine::drag::{DragInfo, DragPhase};
    use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
    use engine::semantics::{SemanticRole, SemanticStore, project_semantics};
    use engine::state::Signal;
    use engine::taffy::{Size, Style};
    use engine::tree::{Paint, WidgetTree};

    use super::*;

    fn slider(value: f32, step: Option<f32>) -> (WidgetTree, Scope, SliderHandle) {
        let mut tree = WidgetTree::new();
        let parent = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_slider(
            &mut tree,
            &scope,
            &ctx,
            Some(parent),
            SliderProps {
                label: "Volumen".to_owned(),
                min: 0.0,
                max: 10.0,
                step,
                width: 200.0,
                value: Signal::new(value),
                on_change: None,
            },
        );
        (tree, scope, handle)
    }

    #[test]
    fn clamp_y_step_se_anclan_en_minimo() {
        assert_eq!(snap_value(-3.0, 0.0, 10.0, Some(2.0)), 0.0);
        assert_eq!(snap_value(9.8, 0.0, 10.0, Some(2.0)), 10.0);
        assert_eq!(snap_value(3.1, 0.0, 10.0, Some(2.0)), 4.0);
        assert_eq!(snap_value(3.1, 0.0, 10.0, None), 3.1);
        assert_eq!(normalize_range(10.0, -2.0), (-2.0, 10.0));
    }

    #[test]
    fn flechas_requieren_foco_y_respetan_limites_y_step() {
        let (mut tree, mut scope, handle) = slider(2.0, Some(2.0));
        let id = handle.id();
        let key = |key| KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers::default(),
        };
        assert!(!route_key(&mut tree, &key(EngineKey::ArrowRight)));
        tree.set_focus(Some(id));
        assert!(route_key(&mut tree, &key(EngineKey::ArrowRight)));
        assert_eq!(handle.value(), 4.0);
        assert!(route_key(&mut tree, &key(EngineKey::End)));
        assert_eq!(handle.value(), 10.0);
        assert!(route_key(&mut tree, &key(EngineKey::ArrowRight)));
        assert_eq!(handle.value(), 10.0);
        scope.dismount(&mut tree);
    }

    #[test]
    fn click_y_drags_de_mouse_y_tactil_actualizan_signal() {
        let (mut tree, mut scope, handle) = slider(0.0, None);
        let id = handle.id();
        assert!(tree.compute_layout(
            tree.root().unwrap_or(id),
            Size {
                width: 300.0,
                height: 80.0,
            },
        ));
        let layout = tree.layout(id).unwrap();
        let left = layout.location.x;
        let top = layout.location.y;
        let width = layout.size.width;
        tree.invoke_on_click_at(id, [left + width, top + CONTROL_HEIGHT * 0.5]);
        assert!((handle.value() - 10.0).abs() < 0.001);

        tree.invoke_on_drag(
            id,
            &DragInfo {
                phase: DragPhase::Moved,
                position: [left + width * 0.5, top + CONTROL_HEIGHT * 0.5],
                delta: [0.0; 2],
                total: [0.0; 2],
                modifiers: engine::keyboard::KeyModifiers::default(),
            },
        );
        assert!((handle.value() - 5.0).abs() < 0.1);

        tree.invoke_on_touch_drag(
            id,
            &DragInfo {
                phase: DragPhase::Moved,
                position: [left, top + CONTROL_HEIGHT * 0.5],
                delta: [0.0; 2],
                total: [0.0; 2],
                modifiers: engine::keyboard::KeyModifiers::default(),
            },
        );
        assert!((handle.value() - 0.0).abs() < 0.001);
        scope.dismount(&mut tree);
    }

    #[test]
    fn semantica_slider_publica_rol_y_valores_numericos() {
        let (mut tree, mut scope, handle) = slider(4.0, Some(0.5));
        let mut store = SemanticStore::new();
        handle.describe_semantics(&mut store);
        let info = store.semantic(handle.id()).unwrap();
        assert_eq!(info.role, SemanticRole::Slider);
        assert_eq!(info.numeric_value, Some(4.0));
        assert_eq!(info.min_numeric_value, Some(0.0));
        assert_eq!(info.max_numeric_value, Some(10.0));
        assert_eq!(info.numeric_value_step, Some(0.5));
        let _update = project_semantics(&tree, &store);
        drop(handle);
        scope.dismount(&mut tree);
    }

    #[test]
    fn binding_externo_actualiza_valor_y_semantica_numerica() {
        let mut tree = WidgetTree::new();
        let parent = tree.create_widget(None, Style::default(), Paint::None);
        let mut scope = Scope::new();
        let value = Signal::new(3.0);
        let semantics = SemanticsHandle::new();
        let context = ContextStore::new();
        context.provide(semantics.clone());
        let handle = mount_slider(
            &mut tree,
            &scope,
            &context,
            Some(parent),
            SliderProps {
                label: "Brillo".to_owned(),
                min: 0.0,
                max: 10.0,
                step: Some(1.0),
                width: 200.0,
                value: value.clone(),
                on_change: None,
            },
        );
        let runtime = engine::state::StateRuntime::new();

        assert!(value.set(8.0));
        assert!(engine::state::drain_ui(&runtime, &mut tree));
        assert_eq!(handle.value(), 8.0);
        assert_eq!(
            semantics.with_store(|store| store.semantic(handle.id()).unwrap().numeric_value),
            Some(8.0)
        );
        scope.dismount(&mut tree);
    }
}
