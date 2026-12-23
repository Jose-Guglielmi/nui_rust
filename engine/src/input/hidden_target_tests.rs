//! P056: una interacción cuyo destino se oculta o desmonta se cancela, no llega
//! a otro widget y no resucita si el destino vuelve a mostrarse.

use super::test_support::{Pointer, send};
use super::*;
use crate::taffy::{Overflow, Size, Style, prelude::length};
use crate::{Paint, TextArea, TextAreaOpts};
use std::cell::RefCell;
use std::rc::Rc;
use winit::event::DeviceId;

const VIEWPORT: [f32; 2] = [400.0, 600.0];
/// Dentro de `target`.
const START: [f32; 2] = [20.0, 20.0];
/// Dentro de `target`, más allá de cualquier umbral.
const FAR: [f32; 2] = [60.0, 20.0];
/// Dentro de `other`.
const OTHER: [f32; 2] = [20.0, 130.0];

type Log = Rc<RefCell<Vec<String>>>;

fn boxed(width: f32, height: f32) -> Style {
    Style {
        size: Size {
            width: length(width),
            height: length(height),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

fn column(mut style: Style) -> Style {
    style.flex_direction = crate::taffy::FlexDirection::Column;
    style
}

/// `root > outer > inner > target` (0..100 px de alto) y, debajo, `root > other`.
struct Rig {
    tree: WidgetTree,
    input: InputState,
    now: Instant,
    root: WidgetId,
    outer: WidgetId,
    inner: WidgetId,
    target: WidgetId,
    other: WidgetId,
    log: Log,
}

impl Rig {
    fn new() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, column(Style::default()), Paint::None);
        let outer = tree.create_widget(Some(root), boxed(200.0, 100.0), Paint::None);
        let inner = tree.create_widget(Some(outer), boxed(200.0, 100.0), Paint::None);
        let target = tree.create_widget(Some(inner), boxed(200.0, 100.0), Paint::None);
        let other = tree.create_widget(Some(root), boxed(200.0, 100.0), Paint::None);
        let mut rig = Self {
            tree,
            input: InputState::new(),
            now: Instant::now(),
            root,
            outer,
            inner,
            target,
            other,
            log: Log::default(),
        };
        rig.layout();
        rig
    }

    /// `Rig::new` con arrastre de ratón y táctil en `target` y click en ambos.
    fn draggable() -> Self {
        let mut rig = Self::new();
        for (id, name) in [(rig.target, "target"), (rig.other, "other")] {
            rig.watch_drag(id, name);
            rig.watch_click(id, name);
        }
        rig
    }

    fn note(&self, name: &str, what: &str) -> impl FnMut(String) + 'static {
        let (log, name, what) = (self.log.clone(), name.to_string(), what.to_string());
        move |detail| log.borrow_mut().push(format!("{name}:{what}{detail}"))
    }
    fn watch_drag(&mut self, id: WidgetId, name: &str) {
        let mut note = self.note(name, "");
        self.tree
            .set_on_drag(id, Box::new(move |_, i| note(format!("{:?}", i.phase))));
        let mut note = self.note(name, "");
        self.tree
            .set_on_touch_drag(id, Box::new(move |_, i| note(format!("{:?}", i.phase))));
    }
    fn watch_click(&mut self, id: WidgetId, name: &str) {
        let mut note = self.note(name, "click");
        self.tree
            .set_on_click(id, Box::new(move |_, _| note(String::new())));
    }
    fn layout(&mut self) {
        self.tree.compute_layout(
            self.root,
            Size {
                width: VIEWPORT[0],
                height: VIEWPORT[1],
            },
        );
    }
    fn send(&mut self, pointer: Pointer) -> InputOutcome {
        self.now += Duration::from_millis(10);
        send(&mut self.input, &mut self.tree, VIEWPORT, pointer, self.now)
    }
    fn display(&mut self, id: WidgetId, display: Display) {
        let mut style = self.tree.style(id).clone();
        style.display = display;
        self.tree.set_style(id, style);
    }
    fn hide(&mut self, id: WidgetId) {
        self.display(id, Display::None);
    }
    fn blink(&mut self, id: WidgetId) {
        self.hide(id);
        self.display(id, Display::Flex);
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
    /// Ningún gesto conserva un destino.
    fn assert_idle(&self) {
        let i = &self.input;
        assert!(i.drag_state.is_none(), "{:?}", i.drag_state);
        assert!(i.touch_drag_state.is_none(), "{:?}", i.touch_drag_state);
        assert!(i.touch_long_press.is_none(), "{:?}", i.touch_long_press);
        assert!(i.indicator_drag.is_none(), "{:?}", i.indicator_drag);
        assert!(i.pinch_touch.is_none(), "{:?}", i.pinch_touch);
        assert!(i.pinch_native_target.is_none());
        assert!(i.scroll_fling.is_none(), "{:?}", i.scroll_fling);
        assert!(i.double_tap_pending.is_none());
        assert_eq!(i.click_target, None);
        assert_eq!(i.pressed, None);
    }
}

/// Cómo presiona, mueve y suelta cada dispositivo.
#[derive(Clone, Copy, Debug)]
enum Device {
    Mouse,
    Touch,
}

const DEVICES: [Device; 2] = [Device::Mouse, Device::Touch];

impl Device {
    fn down(self, rig: &mut Rig, at: [f32; 2]) {
        match self {
            Self::Mouse => {
                rig.send(Pointer::Move(at));
                rig.send(Pointer::Down);
            }
            Self::Touch => {
                rig.send(Pointer::TouchDown(1, at));
            }
        }
    }
    fn moved(self, rig: &mut Rig, at: [f32; 2]) {
        rig.send(match self {
            Self::Mouse => Pointer::Move(at),
            Self::Touch => Pointer::TouchMove(1, at),
        });
    }
    fn up(self, rig: &mut Rig, at: [f32; 2]) {
        match self {
            Self::Mouse => {
                rig.send(Pointer::Move(at));
                rig.send(Pointer::Up);
            }
            Self::Touch => {
                rig.send(Pointer::TouchUp(1, at));
            }
        }
    }
}

/// Arrastra `target`, aplica `change` a mitad y comprueba la cancelación. Al
/// final un gesto nuevo sobre `other` debe funcionar completo.
fn cancels(expected: &[&str], change: impl Fn(&mut Rig)) {
    for device in DEVICES {
        let mut rig = Rig::draggable();
        device.down(&mut rig, START);
        device.moved(&mut rig, FAR);
        assert_eq!(rig.take(), ["target:Started"], "{device:?}");
        change(&mut rig);
        for x in [70.0, 80.0] {
            device.moved(&mut rig, [x, 20.0]);
        }
        device.moved(&mut rig, OTHER);
        device.up(&mut rig, OTHER);
        assert_eq!(rig.take(), expected, "{device:?}");
        rig.assert_idle();

        rig.layout();
        // `other` pudo subir al hueco que dejó `outer`.
        let at = rig.tree.layout(rig.other).unwrap().location;
        let at = [at.x + 20.0, at.y + 20.0];
        device.down(&mut rig, at);
        device.up(&mut rig, at);
        device.down(&mut rig, at);
        device.moved(&mut rig, [at[0] + 40.0, at[1]]);
        device.up(&mut rig, [at[0] + 50.0, at[1]]);
        let log = rig.take();
        // Una captura `on_touch_drag` no hace click: solo el ratón lo hace.
        let expected: &[&str] = match device {
            Device::Mouse => &["other:click", "other:Started"],
            Device::Touch => &["other:Started"],
        };
        assert_eq!(log[..expected.len()], *expected, "{device:?}");
        assert_eq!(log.last().unwrap(), "other:Ended", "{device:?}");
        rig.assert_idle();
    }
}

// ------------------------------------------------------------ Arrastre

#[test]
fn p056_01_hiding_the_target_cancels_the_drag() {
    cancels(&["target:Cancelled"], |rig| rig.hide(rig.target));
}

#[test]
fn p056_02_hiding_an_ancestor_cancels_the_drag() {
    cancels(&["target:Cancelled"], |rig| rig.hide(rig.inner));
}

#[test]
fn p056_03_hiding_two_levels_up_cancels_the_drag() {
    cancels(&["target:Cancelled"], |rig| rig.hide(rig.outer));
}

#[test]
fn p056_04_hidden_and_laid_out_before_the_next_event() {
    cancels(&["target:Cancelled"], |rig| {
        rig.hide(rig.outer);
        rig.layout();
    });
}

#[test]
fn p056_05_showing_it_again_does_not_resume_the_drag() {
    cancels(&["target:Cancelled"], |rig| rig.blink(rig.target));
    cancels(&["target:Cancelled"], |rig| rig.blink(rig.outer));
}

#[test]
fn p056_06_removed_target_gets_no_callback() {
    cancels(&[], |rig| rig.tree.remove(rig.target));
    cancels(&[], |rig| rig.tree.remove(rig.outer));
}

#[test]
fn p056_07_target_replaced_by_another_widget() {
    cancels(&[], |rig| {
        rig.tree.remove(rig.target);
        rig.target = rig
            .tree
            .create_widget(Some(rig.inner), boxed(200.0, 100.0), Paint::None);
        rig.watch_drag(rig.target, "nuevo");
        rig.watch_click(rig.target, "nuevo");
        rig.layout();
    });
}

#[test]
fn p056_08_detached_and_attached_again() {
    cancels(&["target:Cancelled"], |rig| {
        rig.tree.set_children(rig.inner, &[]);
        rig.tree.set_children(rig.inner, &[rig.target]);
    });
}

#[test]
fn p056_09_moved_out_of_the_hidden_ancestor() {
    cancels(&["target:Cancelled"], |rig| {
        rig.hide(rig.inner);
        rig.tree.set_children(rig.outer, &[rig.inner, rig.target]);
    });
}

#[test]
fn p056_10_detached_target_gets_no_more_movement() {
    for device in DEVICES {
        let mut rig = Rig::draggable();
        device.down(&mut rig, START);
        device.moved(&mut rig, FAR);
        rig.take();
        rig.tree.set_children(rig.outer, &[]);
        device.moved(&mut rig, OTHER);
        device.up(&mut rig, OTHER);
        assert_eq!(rig.take(), ["target:Cancelled"], "{device:?}");
        rig.assert_idle();
    }
}

#[test]
fn p056_11_hidden_before_the_first_movement() {
    for device in DEVICES {
        for blink in [false, true] {
            let mut rig = Rig::draggable();
            device.down(&mut rig, START);
            if blink {
                rig.blink(rig.outer);
            } else {
                rig.hide(rig.outer);
            }
            device.moved(&mut rig, FAR);
            device.up(&mut rig, FAR);
            assert_eq!(rig.take(), [""; 0], "{device:?} {blink}");
            rig.assert_idle();
        }
    }
}

#[test]
fn p056_12_hidden_right_before_the_release() {
    for device in DEVICES {
        for blink in [false, true] {
            let mut rig = Rig::draggable();
            device.down(&mut rig, START);
            device.moved(&mut rig, FAR);
            rig.take();
            if blink {
                rig.blink(rig.target);
            } else {
                rig.hide(rig.target);
            }
            match device {
                Device::Mouse => rig.send(Pointer::Up),
                Device::Touch => rig.send(Pointer::TouchUp(1, FAR)),
            };
            assert_eq!(rig.take(), ["target:Cancelled"], "{device:?} {blink}");
            rig.assert_idle();
        }
    }
}

#[test]
fn p056_13_leaving_the_window_does_not_commit_a_hidden_drag() {
    let mut rig = Rig::draggable();
    Device::Mouse.down(&mut rig, START);
    Device::Mouse.moved(&mut rig, FAR);
    rig.take();
    rig.hide(rig.target);
    rig.send(Pointer::Leave);
    assert_eq!(rig.take(), ["target:Cancelled"]);
}

#[test]
fn p056_14_callback_hides_or_removes_its_own_widget() {
    for device in DEVICES {
        for remove in [false, true] {
            let mut rig = Rig::draggable();
            let (target, mut note) = (rig.target, rig.note("target", ""));
            let handler = move |tree: &mut WidgetTree, info: &DragInfo| {
                note(format!("{:?}", info.phase));
                if info.phase == DragPhase::Moved && tree.contains(target) {
                    if remove {
                        tree.remove(target);
                    } else {
                        let mut style = tree.style(target).clone();
                        style.display = Display::None;
                        tree.set_style(target, style);
                    }
                }
            };
            let handler = Rc::new(RefCell::new(handler));
            let h = handler.clone();
            rig.tree
                .set_on_drag(target, Box::new(move |t, i| h.borrow_mut()(t, i)));
            rig.tree
                .set_on_touch_drag(target, Box::new(move |t, i| handler.borrow_mut()(t, i)));
            device.down(&mut rig, START);
            device.moved(&mut rig, FAR);
            device.moved(&mut rig, [70.0, 20.0]);
            device.moved(&mut rig, [80.0, 20.0]);
            device.up(&mut rig, OTHER);
            let expected: &[&str] = if remove {
                &["target:Started", "target:Moved"]
            } else {
                &["target:Started", "target:Moved", "target:Cancelled"]
            };
            assert_eq!(rig.take(), expected, "{device:?} {remove}");
            rig.assert_idle();
        }
    }
}

/// El `leave` del mismo evento oculta el destino antes del `Moved`.
#[test]
fn p056_15_hidden_by_a_hover_callback_of_the_same_event() {
    for device in DEVICES {
        let mut rig = Rig::draggable();
        let outer = rig.outer;
        rig.tree.set_on_hover_leave(
            rig.target,
            Box::new(move |tree, _| {
                let mut style = tree.style(outer).clone();
                style.display = Display::None;
                tree.set_style(outer, style);
            }),
        );
        device.down(&mut rig, START);
        device.moved(&mut rig, FAR);
        device.moved(&mut rig, OTHER);
        device.up(&mut rig, OTHER);
        assert_eq!(
            rig.take(),
            ["target:Started", "target:Cancelled"],
            "{device:?}"
        );
    }
}

#[test]
fn p056_16_cancelled_callback_may_change_the_tree() {
    for device in DEVICES {
        for action in 0..3 {
            let mut rig = Rig::draggable();
            let (target, outer, mut note) = (rig.target, rig.outer, rig.note("target", ""));
            let handler = Rc::new(RefCell::new(
                move |tree: &mut WidgetTree, info: &DragInfo| {
                    note(format!("{:?}", info.phase));
                    if info.phase != DragPhase::Cancelled {
                        return;
                    }
                    let mut style = tree.style(outer).clone();
                    match action {
                        0 => tree.remove(target),
                        1 => tree.remove(outer),
                        _ => {
                            style.display = Display::Flex;
                            tree.set_style(outer, style.clone());
                            style.display = Display::None;
                            tree.set_style(outer, style);
                        }
                    }
                },
            ));
            let h = handler.clone();
            rig.tree
                .set_on_drag(target, Box::new(move |t, i| h.borrow_mut()(t, i)));
            rig.tree
                .set_on_touch_drag(target, Box::new(move |t, i| handler.borrow_mut()(t, i)));
            device.down(&mut rig, START);
            device.moved(&mut rig, FAR);
            rig.hide(outer);
            device.moved(&mut rig, OTHER);
            device.up(&mut rig, OTHER);
            assert_eq!(
                rig.take(),
                ["target:Started", "target:Cancelled"],
                "{device:?} {action}"
            );
            rig.assert_idle();
        }
    }
}

/// Lo que NO es perder el destino no interrumpe el gesto.
#[test]
fn p056_17_unrelated_changes_keep_the_drag() {
    for device in DEVICES {
        let mut rig = Rig::draggable();
        let child = rig
            .tree
            .create_widget(Some(rig.target), boxed(10.0, 10.0), Paint::None);
        rig.layout();
        device.down(&mut rig, START);
        device.moved(&mut rig, FAR);
        rig.hide(rig.other);
        rig.hide(child);
        rig.tree.remove(child);
        rig.tree.set_children(rig.root, &[rig.other, rig.outer]);
        let style = boxed(120.0, 50.0);
        rig.tree.set_style(rig.target, style);
        rig.layout();
        device.moved(&mut rig, [80.0, 20.0]);
        device.up(&mut rig, [80.0, 20.0]);
        let log = rig.take();
        assert_eq!(log[0], "target:Started", "{device:?}");
        assert_eq!(log[1], "target:Moved", "{device:?}");
        assert_eq!(log.last().unwrap(), "target:Ended", "{device:?}");
        assert!(!log.iter().any(|e| e.contains("Cancelled")), "{log:?}");
    }
}

#[test]
fn p056_18_an_old_hide_does_not_cancel_a_new_gesture() {
    for device in DEVICES {
        let mut rig = Rig::draggable();
        rig.blink(rig.outer);
        rig.layout();
        device.down(&mut rig, START);
        device.moved(&mut rig, FAR);
        device.up(&mut rig, [80.0, 20.0]);
        let log = rig.take();
        assert_eq!(log[0], "target:Started", "{device:?}");
        assert_eq!(log.last().unwrap(), "target:Ended", "{device:?}");
    }
}

// --------------------------------------------------------------- Pulsación

#[test]
fn p056_20_hidden_press_does_not_click() {
    for device in DEVICES {
        for hide in 0..4 {
            let mut rig = Rig::new();
            rig.watch_click(rig.target, "target");
            rig.watch_click(rig.root, "root");
            device.down(&mut rig, START);
            match hide {
                0 => rig.hide(rig.target),
                1 => rig.hide(rig.outer),
                2 => rig.blink(rig.target),
                _ => rig.blink(rig.outer),
            }
            device.up(&mut rig, START);
            assert_eq!(rig.take(), [""; 0], "{device:?} {hide}");
            rig.assert_idle();
            rig.display(rig.target, Display::Flex);
            rig.display(rig.outer, Display::Flex);
            rig.layout();
            device.down(&mut rig, START);
            device.up(&mut rig, START);
            assert_eq!(rig.take(), ["target:click"], "{device:?} {hide}");
        }
    }
}

/// El foco de un toque corre antes que su click: si lo oculta, no hay click.
#[test]
fn p056_21_focus_callback_hides_the_tapped_widget() {
    let mut rig = Rig::new();
    rig.watch_click(rig.target, "target");
    rig.tree
        .set_focus_policy(rig.target, crate::tree::FocusPolicy::ALL);
    let outer = rig.outer;
    rig.tree.set_on_focus(
        rig.target,
        Box::new(move |tree, _| {
            let mut style = tree.style(outer).clone();
            style.display = Display::None;
            tree.set_style(outer, style);
        }),
    );
    rig.send(Pointer::TouchDown(1, START));
    rig.send(Pointer::TouchUp(1, START));
    assert_eq!(rig.take(), [""; 0]);
}

#[test]
fn p056_22_double_tap_does_not_pair_across_a_hide() {
    for blink in [false, true] {
        let mut rig = Rig::new();
        let mut note = rig.note("target", "doble");
        rig.tree
            .set_on_double_tap(rig.target, Box::new(move |_, _| note(String::new())));
        let tap = |rig: &mut Rig| {
            rig.send(Pointer::TouchDown(1, START));
            rig.send(Pointer::TouchUp(1, START));
        };
        tap(&mut rig);
        if blink {
            rig.blink(rig.target);
        }
        tap(&mut rig);
        let expected: &[&str] = if blink { &[] } else { &["target:doble"] };
        assert_eq!(rig.take(), expected);
    }
}

// ------------------------------------------------------- Pulsación prolongada

fn long_press(rig: &mut Rig) {
    let mut note = rig.note("target", "largo");
    rig.tree.set_on_long_press(
        rig.target,
        Box::new(move |_, i| note(format!("{:?}", i.phase))),
    );
}

#[test]
fn p056_25_active_long_press_is_cancelled() {
    for blink in [false, true] {
        let mut rig = Rig::new();
        rig.watch_click(rig.target, "target");
        long_press(&mut rig);
        rig.send(Pointer::TouchDown(1, START));
        rig.now += LONG_PRESS_DELAY;
        rig.input.poll_touch_long_press(&mut rig.tree, rig.now);
        if blink {
            rig.blink(rig.outer);
        } else {
            rig.hide(rig.outer);
        }
        rig.send(Pointer::TouchMove(1, FAR));
        rig.send(Pointer::TouchUp(1, FAR));
        assert_eq!(rig.take(), ["target:largoStarted", "target:largoCancelled"]);
        rig.assert_idle();
    }
}

#[test]
fn p056_26_pending_long_press_never_starts() {
    for blink in [false, true] {
        let mut rig = Rig::new();
        rig.watch_click(rig.target, "target");
        long_press(&mut rig);
        rig.send(Pointer::TouchDown(1, START));
        if blink {
            rig.blink(rig.outer);
        } else {
            rig.hide(rig.outer);
        }
        rig.now += LONG_PRESS_DELAY;
        rig.input.poll_touch_long_press(&mut rig.tree, rig.now);
        rig.send(Pointer::TouchUp(1, START));
        assert_eq!(rig.take(), [""; 0], "{blink}");
        rig.assert_idle();
    }
}

// ------------------------------------------------------------------ Scroll

/// Convierte `outer` (exterior) e `inner` (interior) en scrollers con recorrido.
fn scrollers(rig: &mut Rig) {
    let scroll = |height: f32| {
        let mut style = column(boxed(200.0, height));
        style.overflow = crate::taffy::Point {
            x: Overflow::Hidden,
            y: Overflow::Scroll,
        };
        style
    };
    rig.tree.set_style(rig.outer, scroll(100.0));
    rig.tree.set_style(rig.inner, scroll(90.0));
    rig.tree.set_style(rig.target, boxed(200.0, 2000.0));
    rig.tree
        .create_widget(Some(rig.outer), boxed(200.0, 2000.0), Paint::None);
    for id in [rig.outer, rig.inner] {
        rig.tree.set_scrollable(id, true);
    }
    rig.layout();
    assert!(rig.tree.can_scroll_y(rig.inner) && rig.tree.can_scroll_y(rig.outer));
}

const LOW: [f32; 2] = [20.0, 80.0];

fn offsets(rig: &Rig) -> [f32; 2] {
    [rig.inner, rig.outer].map(|id| rig.tree.scroll_offset(id)[1])
}

#[test]
fn p056_30_pan_stops_and_is_not_handed_to_the_outer_scroller() {
    for (blink, layout) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut rig = Rig::new();
        scrollers(&mut rig);
        rig.watch_click(rig.root, "root");
        rig.send(Pointer::TouchDown(1, LOW));
        rig.send(Pointer::TouchMove(1, [20.0, 50.0]));
        assert_eq!(offsets(&rig), [30.0, 0.0]);
        if blink {
            rig.blink(rig.inner);
        } else {
            rig.hide(rig.inner);
        }
        if layout {
            rig.layout();
        }
        let before = offsets(&rig);
        rig.send(Pointer::TouchMove(1, [20.0, 30.0]));
        rig.send(Pointer::TouchMove(1, [20.0, 10.0]));
        rig.send(Pointer::TouchUp(1, [20.0, 10.0]));
        assert_eq!(offsets(&rig), before, "{blink} {layout}");
        assert_eq!(rig.take(), [""; 0]);
        rig.assert_idle();
    }
}

#[test]
fn p056_31_pan_survives_hiding_only_the_pressed_row() {
    let mut rig = Rig::new();
    scrollers(&mut rig);
    let row = rig
        .tree
        .create_widget(Some(rig.target), boxed(200.0, 90.0), Paint::None);
    rig.layout();
    rig.send(Pointer::TouchDown(1, LOW));
    rig.send(Pointer::TouchMove(1, [20.0, 60.0]));
    rig.hide(row);
    rig.layout();
    rig.send(Pointer::TouchMove(1, [20.0, 40.0]));
    assert_eq!(offsets(&rig), [40.0, 0.0]);
}

#[test]
fn p056_32_fling_stops() {
    for blink in [false, true] {
        let mut rig = Rig::new();
        scrollers(&mut rig);
        rig.send(Pointer::TouchDown(1, LOW));
        for y in [60.0, 40.0, 20.0] {
            rig.send(Pointer::TouchMove(1, [20.0, y]));
        }
        rig.send(Pointer::TouchUp(1, [20.0, 20.0]));
        assert!(rig.input.next_scroll_fling_deadline().is_some());
        if blink {
            rig.blink(rig.inner);
        } else {
            rig.hide(rig.inner);
        }
        let before = offsets(&rig);
        rig.now += Duration::from_millis(16);
        rig.input.poll_scroll_fling(&mut rig.tree, rig.now);
        assert_eq!(offsets(&rig), before, "{blink}");
        assert!(rig.input.next_scroll_fling_deadline().is_none());
        rig.assert_idle();
    }
}

#[test]
fn p056_33_scrollbar_thumb_stops() {
    for device in DEVICES {
        for blink in [false, true] {
            let mut rig = Rig::new();
            scrollers(&mut rig);
            let inner = rig.inner;
            let touch = match device {
                Device::Mouse => None,
                Device::Touch => {
                    rig.input.active_touch = Some(1);
                    rig.input.touch_start = Some(START);
                    Some(1)
                }
            };
            rig.input
                .begin_indicator_drag(&mut rig.tree, inner, 1, START, touch);
            device.moved(&mut rig, [20.0, 22.0]);
            assert!(offsets(&rig)[0] > 0.0, "{device:?}");
            if blink {
                rig.blink(inner);
            } else {
                rig.hide(inner);
            }
            let before = offsets(&rig);
            device.moved(&mut rig, [20.0, 40.0]);
            device.moved(&mut rig, [20.0, 60.0]);
            device.up(&mut rig, [20.0, 60.0]);
            assert_eq!(offsets(&rig), before, "{device:?} {blink}");
            rig.assert_idle();
        }
    }
}

// --------------------------------------------------------------- Multitáctil

fn pinch(rig: &mut Rig) {
    for (id, name) in [(rig.target, "target"), (rig.other, "other")] {
        let mut note = rig.note(name, "pinza");
        rig.tree.set_on_pinch(
            id,
            Some(Box::new(move |_, _, i| note(format!("{:?}", i.phase)))),
        );
    }
}

#[test]
fn p056_40_pinch_is_cancelled_and_late_fingers_do_nothing() {
    for action in 0..3 {
        let mut rig = Rig::draggable();
        pinch(&mut rig);
        rig.send(Pointer::TouchDown(1, START));
        rig.send(Pointer::TouchDown(2, [100.0, 20.0]));
        rig.take();
        match action {
            0 => rig.hide(rig.outer),
            1 => rig.blink(rig.outer),
            _ => rig.tree.remove(rig.target),
        }
        rig.send(Pointer::TouchMove(1, [30.0, 20.0]));
        rig.send(Pointer::TouchMove(2, OTHER));
        rig.send(Pointer::TouchUp(1, OTHER));
        rig.send(Pointer::TouchUp(2, OTHER));
        let expected: &[&str] = if action == 2 {
            &[]
        } else {
            &["target:pinzaCancelled"]
        };
        assert_eq!(rig.take(), expected, "{action}");
        rig.assert_idle();
    }
}

#[test]
fn p056_41_native_pinch_is_cancelled() {
    let gesture = |rig: &mut Rig, phase| {
        rig.input.handle_window_event_at(
            &mut rig.tree,
            VIEWPORT,
            &WindowEvent::PinchGesture {
                device_id: DeviceId::dummy(),
                delta: 0.1,
                phase,
            },
            1.0,
            rig.now,
        );
    };
    let mut rig = Rig::new();
    pinch(&mut rig);
    rig.send(Pointer::Move(START));
    gesture(&mut rig, TouchPhase::Started);
    rig.blink(rig.target);
    gesture(&mut rig, TouchPhase::Moved);
    gesture(&mut rig, TouchPhase::Ended);
    assert_eq!(rig.take(), ["target:pinzaStarted", "target:pinzaCancelled"]);
    assert_eq!(rig.input.pinch_native_target, None::<WidgetId>);
}

/// Un ratón y un dedo a la vez, cada uno sobre su widget.
#[test]
fn p056_42_mouse_and_touch_are_cancelled_independently() {
    for hide_mouse in [true, false] {
        let mut rig = Rig::draggable();
        rig.send(Pointer::Move(START));
        rig.send(Pointer::Down);
        rig.send(Pointer::Move(FAR));
        rig.send(Pointer::TouchDown(1, OTHER));
        rig.send(Pointer::TouchMove(1, [60.0, 130.0]));
        assert_eq!(rig.take(), ["target:Started", "other:Started"]);
        let hidden = if hide_mouse { rig.target } else { rig.other };
        // Opción sin relayout: las posiciones siguen siendo válidas.
        rig.hide(hidden);
        rig.send(Pointer::TouchMove(1, [70.0, 130.0]));
        rig.send(Pointer::TouchUp(1, [70.0, 130.0]));
        rig.send(Pointer::Move([80.0, 20.0]));
        rig.send(Pointer::Up);
        let log = rig.take();
        let of =
            |name: &str| -> Vec<&String> { log.iter().filter(|e| e.starts_with(name)).collect() };
        let (gone, kept) = if hide_mouse {
            ("target", "other")
        } else {
            ("other", "target")
        };
        assert_eq!(of(gone), [&format!("{gone}:Cancelled")], "{log:?}");
        assert!(!of(kept).contains(&&format!("{kept}:Cancelled")), "{log:?}");
        assert_eq!(**of(kept).last().unwrap(), format!("{kept}:Ended"));
        rig.assert_idle();
    }
}

/// Tras cancelar, el dedo sigue apoyado: otro dedo no hereda el gesto y los
/// eventos tardíos del primero no tocan el gesto siguiente.
#[test]
fn p056_43_late_events_of_the_cancelled_finger() {
    let mut rig = Rig::draggable();
    rig.send(Pointer::TouchDown(1, START));
    rig.send(Pointer::TouchMove(1, FAR));
    rig.take();
    rig.hide(rig.target);
    rig.send(Pointer::TouchMove(1, FAR));
    assert_eq!(rig.take(), ["target:Cancelled"]);
    rig.send(Pointer::TouchCancel(1, FAR));
    rig.send(Pointer::TouchDown(2, OTHER));
    rig.send(Pointer::TouchMove(1, [90.0, 130.0]));
    rig.send(Pointer::TouchUp(1, [90.0, 130.0]));
    assert_eq!(rig.take(), [""; 0]);
    rig.send(Pointer::TouchMove(2, [60.0, 130.0]));
    rig.send(Pointer::TouchUp(2, [60.0, 130.0]));
    let log = rig.take();
    assert_eq!(log[0], "other:Started");
    assert_eq!(log.last().unwrap(), "other:Ended");
}

#[test]
fn p056_44_window_interruptions_after_a_hide_cancel_once() {
    let mut rig = Rig::draggable();
    rig.send(Pointer::TouchDown(1, START));
    rig.send(Pointer::TouchMove(1, FAR));
    rig.take();
    rig.hide(rig.target);
    rig.input.cancel_touch_gestures(&mut rig.tree);
    rig.input.cancel_touch_gestures(&mut rig.tree);
    rig.send(Pointer::TouchUp(1, FAR));
    assert_eq!(rig.take(), ["target:Cancelled"]);
    rig.assert_idle();
}

// ------------------------------------------------------- Selección y memoria

/// Arrastre de selección que deja el autoscroll activo en un `TextArea` real.
fn selecting() -> (Rig, TextArea) {
    let mut rig = Rig::new();
    let area = TextArea::new(
        &mut rig.tree,
        rig.target,
        TextAreaOpts {
            width: 180.0,
            height: 90.0,
            ..TextAreaOpts::default()
        },
    );
    let text: Vec<String> = (0..60).map(|line| format!("línea {line}")).collect();
    area.set_value(&mut rig.tree, &text.join("\n"));
    area.set_caret(&mut rig.tree, 0);
    rig.layout();
    rig.tree.run_post_layout_hooks();
    rig.tree
        .scroll_to_start(area.widget(), crate::tree::Axis::Y);
    Device::Mouse.down(&mut rig, [20.0, 20.0]);
    Device::Mouse.moved(&mut rig, [20.0, 40.0]);
    Device::Mouse.moved(&mut rig, [20.0, 160.0]);
    assert!(area.selection().is_some());
    assert!(rig.tree.next_autoscroll_deadline().is_some());
    (rig, area)
}

#[test]
fn p056_50_text_selection_stops_with_its_editor() {
    for blink in [false, true] {
        let (mut rig, area) = selecting();
        if blink {
            rig.blink(rig.outer);
        } else {
            rig.hide(rig.outer);
        }
        Device::Mouse.moved(&mut rig, [20.0, 200.0]);
        let (selection, offset) = (area.selection(), rig.tree.scroll_offset(area.widget()));
        assert!(rig.tree.next_autoscroll_deadline().is_none(), "{blink}");
        rig.tree.poll_autoscroll(rig.now + Duration::from_secs(1));
        Device::Mouse.moved(&mut rig, [20.0, 5.0]);
        Device::Mouse.up(&mut rig, [20.0, 5.0]);
        assert_eq!(area.selection(), selection, "{blink}");
        assert_eq!(rig.tree.scroll_offset(area.widget()), offset, "{blink}");
        rig.assert_idle();
    }
}

#[test]
fn p056_51_unmounted_editor_leaves_no_autoscroll() {
    let (mut rig, _area) = selecting();
    rig.tree.remove(rig.target);
    Device::Mouse.moved(&mut rig, [20.0, 200.0]);
    assert!(rig.tree.autoscroll_scroller().is_none());
    Device::Mouse.up(&mut rig, [20.0, 200.0]);
    rig.assert_idle();
}

/// Los punteros de un gesto cancelado no conservan nada de lo desmontado.
#[test]
fn p056_52_thousand_cancelled_gestures_retain_nothing() {
    let mut rig = Rig::new();
    let token = Rc::new(());
    for round in 0..1000 {
        let target = rig
            .tree
            .create_widget(Some(rig.inner), boxed(200.0, 100.0), Paint::None);
        rig.tree.set_children(rig.inner, &[target]);
        let held = token.clone();
        rig.tree
            .set_on_drag(target, Box::new(move |_, _| drop(held.clone())));
        rig.layout();
        Device::Mouse.down(&mut rig, START);
        Device::Mouse.moved(&mut rig, FAR);
        if round % 2 == 0 {
            rig.hide(rig.outer);
            Device::Mouse.moved(&mut rig, START);
            rig.display(rig.outer, Display::Flex);
        }
        rig.tree.remove(target);
        Device::Mouse.up(&mut rig, START);
        rig.assert_idle();
    }
    assert_eq!(Rc::strong_count(&token), 1);
}

/// Los tiradores de selección se ocultan mientras se arrastran fuera del
/// viewport; ocultar su editor sí termina el gesto.
#[test]
fn p056_53_engine_handle_hidden_during_its_own_drag() {
    for device in DEVICES {
        let mut rig = Rig::draggable();
        device.down(&mut rig, START);
        device.moved(&mut rig, FAR);
        let mut style = rig.tree.style(rig.target).clone();
        style.display = Display::None;
        rig.tree.set_style_keeping_gesture(rig.target, style);
        device.moved(&mut rig, [70.0, 20.0]);
        assert_eq!(rig.take(), ["target:Started", "target:Moved"], "{device:?}");
        rig.hide(rig.outer);
        device.moved(&mut rig, [80.0, 20.0]);
        device.up(&mut rig, [80.0, 20.0]);
        assert_eq!(rig.take(), ["target:Cancelled"], "{device:?}");
    }
}
