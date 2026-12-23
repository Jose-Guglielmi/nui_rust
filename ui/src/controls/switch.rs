//! `Switch`: interruptor booleano controlado por una [`Signal<bool>`].
//!
//! La señal externa es la fuente de verdad: cambios hechos por la app y
//! cambios del control recorren el mismo binding visual. Click, `Enter`,
//! `Space` y [`SwitchHandle::toggle`] escriben la señal y llaman `on_change`
//! una sola vez por cambio efectivo. El nodo raíz es enfocable y publica
//! `SemanticRole::Switch` con estado toggle.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use engine::keyboard::{EngineKey, KeyInfo};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore, SemanticsHandle};
use engine::state::{Signal, bind_with_fn};
use engine::taffy::prelude::{AlignItems, Size, length};
use engine::taffy::{Display, FlexDirection, LengthPercentageAuto, Position, Rect, Style};
use engine::tree::{Paint, TreeId, WidgetId, WidgetTree};
use engine::{ListenerId, ListenerPhase};

use crate::compose::{ContainerProps, TreeHandle, mount_container, mount_text, text_paint};
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::theme::Theme;
use crate::tree_identity::same_tree;

const TRACK_WIDTH: f32 = 36.0;
const TRACK_HEIGHT: f32 = 20.0;
const KNOB_SIZE: f32 = 14.0;
const TRACK_RADIUS: f32 = TRACK_HEIGHT * 0.5;

type ChangeCallback = Box<dyn FnMut(bool) + 'static>;
type ChangeSlot = Rc<RefCell<Option<ChangeCallback>>>;

/// Handle de un switch controlado y montado.
pub struct SwitchHandle {
    id: WidgetId,
    tree: TreeId,
    track_id: WidgetId,
    knob_id: WidgetId,
    label: Arc<Mutex<String>>,
    value: Signal<bool>,
    on_change: ChangeSlot,
    semantics: Option<SemanticsHandle>,
    alive: Rc<Cell<bool>>,
    #[allow(dead_code)]
    listeners: Vec<ListenerId>,
}

impl TreeHandle for SwitchHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl SwitchHandle {
    fn tree_matches(&self, tree: &WidgetTree) -> bool {
        self.alive.get() && self.id != WidgetId::dangling() && same_tree(self.tree, tree)
    }

    /// Id del nodo raíz enfocable.
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Estado vigente leído desde la señal controlada.
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.value.get()
    }

    /// Alterna por la misma ruta que el click y el teclado.
    pub fn toggle(&mut self) {
        if self.alive.get() {
            let label = self
                .label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            perform_set(
                &self.value,
                !self.value.get(),
                &self.on_change,
                self.semantics.as_ref(),
                self.id,
                &label,
            );
        }
    }

    /// Fija el estado por la misma ruta que una interacción del usuario.
    pub fn set_on(&mut self, on: bool) {
        if self.alive.get() {
            let label = self
                .label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            perform_set(
                &self.value,
                on,
                &self.on_change,
                self.semantics.as_ref(),
                self.id,
                &label,
            );
        }
    }

    /// Reemplaza el nombre accesible sin cambiar el texto visible.
    pub fn set_accessible_label(&mut self, label: impl Into<String>) {
        let label = label.into();
        *self
            .label
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = label.clone();
        if self.alive.get()
            && let Some(semantics) = &self.semantics
        {
            semantics.set_semantic(
                self.id,
                SemanticInfo::new(SemanticRole::Switch, label).with_checked(self.is_on()),
            );
        }
    }

    /// Instala la semántica vigente en el store del llamador.
    pub fn describe_semantics(&self, store: &mut SemanticStore) {
        if self.alive.get() {
            let label = self
                .label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            store.set_semantic(
                self.id,
                SemanticInfo::new(SemanticRole::Switch, label).with_checked(self.is_on()),
            );
        }
    }

    /// Aplica foco visual en el mismo subárbol, sin recrearlo.
    pub fn set_focus_visible(&self, tree: &mut WidgetTree, focused: bool) {
        if !self.tree_matches(tree) {
            return;
        }
        apply_switch_visual(tree, self.track_id, self.knob_id, self.value.get(), focused);
    }
}

/// Monta un switch controlado: `value` conserva la propiedad del estado.
#[must_use]
pub fn mount_switch(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    label: &str,
    value: &Signal<bool>,
    on_change: Option<Box<dyn FnMut(bool) + 'static>>,
) -> SwitchHandle {
    let theme = ctx.resolve::<Theme>().unwrap_or_else(|_| Theme::light());
    let semantics = ctx.resolve::<SemanticsHandle>().ok();
    let alive = Rc::new(Cell::new(true));
    let changes: ChangeSlot = Rc::new(RefCell::new(on_change));
    let accessible_label = Arc::new(Mutex::new(label.to_owned()));
    let checked = value.get();

    if scope.disposed() || scope.bind(tree).is_err() {
        return SwitchHandle {
            id: WidgetId::dangling(),
            tree: tree.id(),
            track_id: WidgetId::dangling(),
            knob_id: WidgetId::dangling(),
            label: accessible_label,
            value: value.clone(),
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
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::CENTER,
            gap: Size {
                width: length(8.0),
                height: length(0.0),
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
            position: Position::Relative,
            size: Size {
                width: length(TRACK_WIDTH),
                height: length(TRACK_HEIGHT),
            },
            ..Style::default()
        }),
    );
    let track_id = track.id();
    tree.set_paint(
        track_id,
        Paint::Solid {
            color: switch_track_color(checked, false),
        },
    );
    tree.set_corner_radius(track_id, TRACK_RADIUS);

    let knob = mount_container(
        tree,
        scope,
        Some(track_id),
        ContainerProps::new(Style {
            position: Position::Absolute,
            inset: Rect {
                left: LengthPercentageAuto::length(switch_knob_left(checked)),
                top: LengthPercentageAuto::length((TRACK_HEIGHT - KNOB_SIZE) * 0.5),
                right: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::auto(),
            },
            size: Size {
                width: length(KNOB_SIZE),
                height: length(KNOB_SIZE),
            },
            ..Style::default()
        }),
    );
    let knob_id = knob.id();
    tree.set_paint(
        knob_id,
        Paint::Solid {
            color: [0.98, 0.99, 1.0, 1.0],
        },
    );
    tree.set_corner_radius(knob_id, KNOB_SIZE * 0.5);
    tree.set_children(track_id, &[knob_id]);

    let label_node = mount_text(
        tree,
        scope,
        Some(id),
        label,
        Style::default(),
        text_paint(label, 14.0, theme.on_surface.to_array()),
    );
    tree.set_children(id, &[track_id, label_node.id()]);

    apply_switch_visual(tree, track_id, knob_id, checked, false);
    let focus = Arc::new(AtomicBool::new(false));
    let focus_binding = Arc::clone(&focus);
    let binding_semantics = semantics.as_ref().map(SemanticsHandle::update_sink);
    let binding_label = Arc::clone(&accessible_label);
    let binding = bind_with_fn(tree, id, value, move |tree, _widget, checked| {
        apply_switch_visual(
            tree,
            track_id,
            knob_id,
            *checked,
            focus_binding.load(Ordering::Relaxed),
        );
        if let Some(semantics) = &binding_semantics {
            let label = binding_label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            semantics.set_semantic(
                id,
                SemanticInfo::new(SemanticRole::Switch, label).with_checked(*checked),
            );
        }
    });
    scope.on_cleanup(move || {
        let _ = binding.cancel();
    });

    let mut listeners = Vec::with_capacity(4);

    let click_value = value.clone();
    let click_changes = Rc::clone(&changes);
    let click_semantics = semantics.clone();
    let click_label = Arc::clone(&accessible_label);
    listeners.push(scope.own_listener(tree.add_click_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |_tree, widget| {
            let label = click_label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            perform_set(
                &click_value,
                !click_value.get(),
                &click_changes,
                click_semantics.as_ref(),
                widget,
                &label,
            );
        }),
    )));

    let key_value = value.clone();
    let key_changes = Rc::clone(&changes);
    let key_semantics = semantics.clone();
    let key_label = Arc::clone(&accessible_label);
    listeners.push(scope.own_listener(tree.add_key_handler(
        id,
        Box::new(move |tree, info: &KeyInfo| {
            if !matches!(info.key, EngineKey::Enter | EngineKey::Character(' ')) {
                return false;
            }
            if tree.focused() != Some(id) {
                return false;
            }
            let label = key_label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            perform_set(
                &key_value,
                !key_value.get(),
                &key_changes,
                key_semantics.as_ref(),
                id,
                &label,
            );
            true
        }),
    )));

    let focus_value = value.clone();
    listeners.push(scope.own_listener(tree.add_focus_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new({
            let focus = Arc::clone(&focus);
            move |tree, _| {
                focus.store(true, Ordering::Relaxed);
                apply_switch_visual(tree, track_id, knob_id, focus_value.get(), true);
            }
        }),
    )));
    let blur_value = value.clone();
    listeners.push(scope.own_listener(tree.add_blur_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new({
            let focus = Arc::clone(&focus);
            move |tree, _| {
                focus.store(false, Ordering::Relaxed);
                apply_switch_visual(tree, track_id, knob_id, blur_value.get(), false);
            }
        }),
    )));

    if let Some(semantics) = &semantics {
        let info = SemanticInfo::new(
            SemanticRole::Switch,
            accessible_label
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        )
        .with_checked(checked);
        semantics.set_semantic(id, info);
    }

    let alive_cleanup = Rc::clone(&alive);
    scope.on_cleanup(move || alive_cleanup.set(false));

    SwitchHandle {
        id,
        tree: tree.id(),
        track_id,
        knob_id,
        label: accessible_label,
        value: value.clone(),
        on_change: changes,
        semantics,
        alive,
        listeners,
    }
}

fn perform_set(
    value: &Signal<bool>,
    next: bool,
    changes: &ChangeSlot,
    semantics: Option<&SemanticsHandle>,
    id: WidgetId,
    label: &str,
) {
    if value.set(next) {
        if let Some(semantics) = semantics {
            semantics.set_semantic(
                id,
                SemanticInfo::new(SemanticRole::Switch, label).with_checked(next),
            );
        }
        let mut slot = changes.borrow_mut().take();
        if let Some(callback) = slot.as_mut() {
            callback(next);
        }
        *changes.borrow_mut() = slot;
    }
}

fn switch_knob_left(on: bool) -> f32 {
    if on {
        TRACK_WIDTH - KNOB_SIZE - 3.0
    } else {
        3.0
    }
}

fn switch_track_color(on: bool, focused: bool) -> [f32; 4] {
    match (on, focused) {
        (true, true) => [0.36, 0.76, 1.0, 1.0],
        (true, false) => [0.13, 0.58, 0.93, 1.0],
        (false, true) => [0.39, 0.48, 0.63, 1.0],
        (false, false) => [0.27, 0.32, 0.42, 1.0],
    }
}

fn apply_switch_visual(
    tree: &mut WidgetTree,
    track: WidgetId,
    knob: WidgetId,
    checked: bool,
    focused: bool,
) {
    if tree.contains(track) {
        tree.set_paint(
            track,
            Paint::Solid {
                color: switch_track_color(checked, focused),
            },
        );
    }
    if tree.contains(knob) {
        let mut style = tree.style(knob).clone();
        style.inset.left = LengthPercentageAuto::length(switch_knob_left(checked));
        tree.set_style(knob, style);
    }
}

#[cfg(test)]
mod tests {
    use engine::keyboard::{KeyInfo, KeyModifiers, route_key};
    use engine::taffy::Style;
    use engine::tree::Paint;

    use super::*;
    use crate::test_support::lock_hub;

    #[test]
    fn toggle_click_teclado_y_semantica_de_switch() {
        let _guard = lock_hub();
        let mut tree = WidgetTree::new();
        let parent = tree.create_widget(None, Style::default(), Paint::None);
        let mut scope = Scope::new();
        let ctx = ContextStore::new();
        let value = Signal::new(false);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&changes);
        let handle = mount_switch(
            &mut tree,
            &scope,
            &ctx,
            Some(parent),
            "Wi-Fi",
            &value,
            Some(Box::new(move |next| seen.borrow_mut().push(next))),
        );

        tree.invoke_on_click(handle.id());
        assert!(handle.is_on());
        tree.set_focus(Some(handle.id()));
        assert!(route_key(
            &mut tree,
            &KeyInfo {
                key: EngineKey::Character(' '),
                text: Some(' '),
                modifiers: KeyModifiers::default(),
            }
        ));
        assert!(!handle.is_on());
        assert_eq!(*changes.borrow(), [true, false]);

        let mut store = SemanticStore::new();
        handle.describe_semantics(&mut store);
        let info = store.semantic(handle.id()).unwrap();
        assert_eq!(info.role, SemanticRole::Switch);
        assert_eq!(info.checked, Some(false));
        scope.dismount(&mut tree);
    }
}
