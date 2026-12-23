//! Scheduler de wakes programados (2B-D4, Parte 1).
//!
//! Un *wake* es un deadline por widget: el árbol guarda la cola, y el event
//! loop la sondea con [`WidgetTree::deliver_due_wakes`]. Los callbacks no se
//! ejecutan desde el input ni desde un traversal: se entregan en el hilo UI,
//! con el patrón take/restore de ranuras ([`WidgetTree::invoke_slot`]), así
//! que un handler puede mutar el árbol libremente.
//!
//! # Tokens y árboles
//!
//! Los [`WakeToken`] se generan con un contador atómico GLOBAL: son únicos
//! entre árboles y no se reutilizan. `cancel_wake` busca el token en la cola
//! del árbol receptor; un token de OTRO árbol no encuentra entrada y la
//! llamada es un no-op (`false`). Es una restricción provisoria hasta que
//! exista `TreeId` (2D.0): no hay forma de distinguir "token ajeno" de "token
//! ya entregado".
//!
//! # Capas
//!
//! `User` es la capa pública (`schedule_wake` / `set_on_wake`); `Internal`
//! la usan los controles del engine (p. ej. el blink del caret) mediante
//! `schedule_wake_internal` / `set_on_wake_internal`. Ambas comparten cola y
//! se distinguen por el slot invocado.
//!
//! # Determinismo y presupuesto
//!
//! Las entregas de una pasada se ordenan por `(deadline, seq)`: deadlines
//! iguales conservan el orden de programación. Cada pasada entrega como
//! máximo [`MAX_WAKES_PER_PASS`]; el resto vuelve a la cola. Un rearme
//! pedido DURANTE una entrega con `deadline <= now` se difiere
//! [`MIN_REARM_DELAY`] para evitar un busy-loop de callbacks.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::tree::{WidgetId, WidgetTree};

/// Identificador opaco de un wake programado.
///
/// Se genera globalmente (único entre árboles) y no se reutiliza. No tiene
/// constructor público: solo `schedule_wake`/`schedule_wake_internal` lo
/// entregan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WakeToken(u64);

/// Contador global de tokens. Arranca en 1 para que el primer token nunca
/// sea el valor nulo; `fetch_add` es suficiente porque el agotamiento de
/// `u64` es inalcanzable en la práctica.
static NEXT_WAKE_TOKEN: AtomicU64 = AtomicU64::new(1);

impl WakeToken {
    fn next() -> Self {
        Self(NEXT_WAKE_TOKEN.fetch_add(1, Ordering::Relaxed))
    }
}

/// Error de programación de un wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeError {
    /// El `owner` ya no existe en el árbol (id obsoleto).
    DeadOwner,
    /// El `owner` existe pero no cuelga de la raíz activa (subárbol
    /// keep-alive detached).
    DetachedOwner,
}

/// Señal entregada a un handler de wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeSignal {
    /// El deadline venció. `now` es el reloj de la pasada de entrega (puede
    /// ser posterior al deadline si el loop despertó tarde).
    Due {
        /// Token del wake vencido (permite cancelar/reprogramar).
        token: WakeToken,
        /// Deadline originalmente programado.
        deadline: Instant,
        /// Reloj de la pasada de entrega.
        now: Instant,
    },
    /// La ventana ganó/perdió actividad (foco real, suspensión). Se entrega
    /// al slot INTERNAL del widget enfocado.
    WindowActivity {
        /// `true` si la ventana pasó a activa; `false` si perdió actividad.
        active: bool,
        /// Reloj del cambio de actividad.
        now: Instant,
    },
}

/// Capa de la cola que determina qué slot se invoca al vencer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WakeLayer {
    User,
    Internal,
}

/// Entrada pendiente de la cola.
pub(crate) struct WakeEntry {
    pub(crate) token: WakeToken,
    pub(crate) owner: WidgetId,
    pub(crate) deadline: Instant,
    /// Orden de programación para desempatar deadlines iguales.
    pub(crate) seq: u64,
    pub(crate) layer: WakeLayer,
}

/// Estado interno del scheduler. Vive en [`WidgetTree`].
pub(crate) struct WakeQueue {
    /// Entradas pendientes, sin ordenar.
    pub(crate) entries: Vec<WakeEntry>,
    /// Siguiente `seq` monótono (wrapping) asignado al programar.
    pub(crate) next_seq: u64,
    /// Entradas de la pasada de entrega EN CURSO. `cancel_wake` también las
    /// quita de aquí.
    pub(crate) batch: Vec<WakeEntry>,
    /// `Some(now)` mientras [`WidgetTree::deliver_due_wakes`] invoca
    /// callbacks. Sirve al anti busy-loop de rearmes.
    pub(crate) delivering_now: Option<Instant>,
    /// `true` mientras el ciclo de vida está suspendido: no se entrega ni se
    /// reporta deadline.
    pub(crate) held: bool,
    /// Piso de reporte cuando una pasada dejó sobrantes vencidos: evita
    /// publicar un `WaitUntil` ya pasado y el busy-loop del event loop.
    pub(crate) overflow_floor: Option<Instant>,
}

impl WakeQueue {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_seq: 0,
            batch: Vec::new(),
            delivering_now: None,
            held: false,
            overflow_floor: None,
        }
    }

    /// Programa una entrada y devuelve su token.
    pub(crate) fn schedule(
        &mut self,
        owner: WidgetId,
        deadline: Instant,
        layer: WakeLayer,
    ) -> WakeToken {
        let token = WakeToken::next();
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.entries.push(WakeEntry {
            token,
            owner,
            deadline,
            seq,
            layer,
        });
        token
    }

    /// Quita el token de la cola Y del batch en curso. `false` si no existe
    /// (token ya entregado, cancelado o de otro árbol).
    pub(crate) fn cancel(&mut self, token: WakeToken) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.token != token);
        let mut found = self.entries.len() != before;
        if !found {
            let before_batch = self.batch.len();
            self.batch.retain(|entry| entry.token != token);
            found = self.batch.len() != before_batch;
        }
        found
    }

    /// Deadline más temprano pendiente, o `None` si la cola está vacía o
    /// retenida.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        if self.held {
            return None;
        }
        self.entries
            .iter()
            .map(|entry| entry.deadline)
            .min()
            .map(|deadline| {
                self.overflow_floor
                    .map_or(deadline, |floor| deadline.max(floor))
            })
    }

    /// Prepara la pasada de entrega: retira TODAS las entradas vencidas,
    /// las ordena por `(deadline, seq)` y deja como máximo
    /// [`MAX_WAKES_PER_PASS`] en `batch`; las sobrantes vuelven a `entries`.
    ///
    /// Devuelve el tamaño del batch (0 si `held` o no hay vencidas).
    pub(crate) fn begin_delivery(&mut self, now: Instant) -> usize {
        self.overflow_floor = None;
        if self.held {
            return 0;
        }
        // Defensa ante una pasada anterior interrumpida por un pánico: las
        // entradas que quedaron en `batch` vuelven a la cola para no perderse.
        if !self.batch.is_empty() {
            self.entries.append(&mut self.batch);
        }
        self.delivering_now = None;

        let mut due = Vec::new();
        self.entries.retain(|entry| {
            if entry.deadline <= now {
                due.push(WakeEntry {
                    token: entry.token,
                    owner: entry.owner,
                    deadline: entry.deadline,
                    seq: entry.seq,
                    layer: entry.layer,
                });
                false
            } else {
                true
            }
        });
        if due.is_empty() {
            return 0;
        }
        due.sort_by(|a, b| a.deadline.cmp(&b.deadline).then(a.seq.cmp(&b.seq)));
        if due.len() > MAX_WAKES_PER_PASS {
            let rest = due.split_off(MAX_WAKES_PER_PASS);
            self.entries.extend(rest);
            self.overflow_floor = Some(now + MIN_REARM_DELAY);
        }
        self.batch = due;
        self.delivering_now = Some(now);
        self.batch.len()
    }

    /// Extrae la entrada del frente del batch (orden de entrega).
    pub(crate) fn pop_batch(&mut self) -> Option<WakeEntry> {
        if self.batch.is_empty() {
            None
        } else {
            Some(self.batch.remove(0))
        }
    }

    /// Quita de la cola y del batch todas las entradas de `owner`.
    pub(crate) fn purge_owner(&mut self, owner: WidgetId) {
        self.entries.retain(|entry| entry.owner != owner);
        self.batch.retain(|entry| entry.owner != owner);
    }

    /// `true` si no hay nada pendiente (cola y batch).
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.batch.is_empty()
    }
}

impl Default for WakeQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Handler de wake: recibe el árbol, el `owner` y la señal. Misma semántica
/// de mutación que el resto de handlers (`&mut WidgetTree` fuera de cualquier
/// traversal); el árbol restaura el slot tras la invocación.
pub type WakeHandler = Box<dyn FnMut(&mut WidgetTree, WidgetId, WakeSignal)>;

/// Diferencia mínima impuesta a un rearme pedido DURANTE una entrega con
/// deadline ya vencido (anti busy-loop).
pub(crate) const MIN_REARM_DELAY: Duration = Duration::from_millis(16);

/// Tope de entregas por pasada [`WidgetTree::deliver_due_wakes`].
pub(crate) const MAX_WAKES_PER_PASS: usize = 64;

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use crate::taffy::Style;
    use crate::text_field::{TextField, TextFieldOpts};
    use crate::tree::{FocusPolicy, Paint};
    use taffy::prelude::Size;

    fn tree_with_root() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        (tree, root)
    }

    fn take_signal(cell: &Rc<RefCell<Vec<WakeSignal>>>, signal: WakeSignal) {
        cell.borrow_mut().push(signal);
    }

    #[test]
    fn delivers_in_deadline_then_sequence_order() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_clock_now(t);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        tree.set_on_wake(
            root,
            Some(Box::new(move |_tree, _id, signal| {
                take_signal(&sink, signal);
            })),
        );

        let late = tree
            .schedule_wake(root, t + Duration::from_millis(30))
            .unwrap();
        let first = tree
            .schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        let second = tree
            .schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        assert_eq!(tree.pending_wakes(), 3);

        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(40)), 3);
        assert_eq!(tree.pending_wakes(), 0);
        let signals = seen.borrow();
        let tokens: Vec<WakeToken> = signals
            .iter()
            .map(|signal| match signal {
                WakeSignal::Due { token, .. } => *token,
                WakeSignal::WindowActivity { .. } => panic!("señal inesperada"),
            })
            .collect();
        assert_eq!(tokens, vec![first, second, late]);
    }

    #[test]
    fn cancel_removes_from_queue_and_from_in_flight_batch() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_clock_now(t);
        let target = Rc::new(Cell::new(None));
        let slot = Rc::clone(&target);
        tree.set_on_wake(
            root,
            Some(Box::new(move |tree, _id, signal| {
                if let WakeSignal::Due { .. } = signal
                    && let Some(token) = slot.take()
                {
                    // El segundo token aún está en el batch de esta pasada.
                    assert!(tree.cancel_wake(token));
                }
            })),
        );

        let _first = tree
            .schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        let second = tree
            .schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        target.set(Some(second));
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 1);
        assert_eq!(tree.pending_wakes(), 0);
    }

    #[test]
    fn cancel_outside_delivery_removes_pending_token() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        let token = tree
            .schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        assert_eq!(tree.pending_wakes(), 1);
        assert!(tree.cancel_wake(token));
        assert!(!tree.cancel_wake(token));
        assert_eq!(tree.pending_wakes(), 0);
        assert_eq!(tree.next_wake_deadline(), None);
    }

    #[test]
    fn dead_owner_and_detached_owner_are_errors() {
        let (mut tree, root) = tree_with_root();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        let t = Instant::now();

        assert!(
            tree.schedule_wake(child, t).is_ok(),
            "un hijo conectado a la raíz es programable"
        );

        tree.set_children(root, &[]);
        assert_eq!(tree.schedule_wake(child, t), Err(WakeError::DetachedOwner));

        tree.remove(child);
        assert_eq!(tree.schedule_wake(child, t), Err(WakeError::DeadOwner));
    }

    #[test]
    fn owner_destroyed_before_delivery_is_discarded() {
        let (mut tree, root) = tree_with_root();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        let t = Instant::now();
        tree.schedule_wake(child, t + Duration::from_millis(10))
            .unwrap();
        tree.remove(child);
        assert_eq!(tree.pending_wakes(), 0);
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 0);
    }

    #[test]
    fn detach_purges_only_the_omitted_subtree_and_reconnect_does_not_restore() {
        let (mut tree, root) = tree_with_root();
        let a = tree.create_widget(Some(root), Style::default(), Paint::None);
        let a_child = tree.create_widget(Some(a), Style::default(), Paint::None);
        let b = tree.create_widget(Some(root), Style::default(), Paint::None);
        let t = Instant::now();
        tree.set_on_wake(b, Some(Box::new(|_tree, _id, _signal| {})));
        tree.schedule_wake(a_child, t + Duration::from_millis(10))
            .unwrap();
        tree.schedule_wake(b, t + Duration::from_millis(10))
            .unwrap();
        assert_eq!(tree.pending_wakes(), 2);

        // `a` (con su subárbol) queda detached; `b` sigue conectado.
        tree.set_children(root, &[b]);
        assert_eq!(tree.pending_wakes(), 1, "solo sobrevive el wake de b");

        // Reconectar no restaura lo purgado.
        tree.set_children(root, &[b, a]);
        assert_eq!(tree.pending_wakes(), 1);
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 1);
    }

    #[test]
    fn delete_subtree_purges_descendant_wakes() {
        let (mut tree, root) = tree_with_root();
        let a = tree.create_widget(Some(root), Style::default(), Paint::None);
        let a_child = tree.create_widget(Some(a), Style::default(), Paint::None);
        let t = Instant::now();
        tree.schedule_wake(a_child, t + Duration::from_millis(10))
            .unwrap();
        tree.remove(a);
        assert_eq!(tree.pending_wakes(), 0);
        assert_eq!(tree.next_wake_deadline(), None);
    }

    #[test]
    fn rearm_from_callback_is_deferred_to_next_pass_with_min_delay() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_clock_now(t);
        let armed = Rc::new(Cell::new(false));
        let flag = Rc::clone(&armed);
        tree.set_on_wake(
            root,
            Some(Box::new(move |tree, id, signal| {
                if let WakeSignal::Due { .. } = signal
                    && !flag.replace(true)
                {
                    // Deadline ya vencido: durante la entrega se difiere.
                    tree.schedule_wake(id, t).unwrap();
                }
            })),
        );

        tree.schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(10)), 1);
        assert_eq!(tree.pending_wakes(), 1);
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t + Duration::from_millis(10) + MIN_REARM_DELAY)
        );
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 0);
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(26)), 1);
    }

    #[test]
    fn past_deadline_outside_delivery_is_delivered_next_pass_once() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_on_wake(root, Some(Box::new(|_, _, _| {})));
        tree.schedule_wake(root, t - Duration::from_millis(50))
            .unwrap();
        assert_eq!(tree.deliver_due_wakes(t), 1);
        assert_eq!(tree.deliver_due_wakes(t), 0);
        assert_eq!(tree.next_wake_deadline(), None);
    }

    #[test]
    fn each_pass_is_capped_at_max_wakes() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        let calls = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&calls);
        tree.set_on_wake(
            root,
            Some(Box::new(move |_tree, _id, _signal| {
                counter.set(counter.get() + 1);
            })),
        );
        for _ in 0..(MAX_WAKES_PER_PASS + 6) {
            tree.schedule_wake(root, t + Duration::from_millis(10))
                .unwrap();
        }
        assert_eq!(tree.pending_wakes(), MAX_WAKES_PER_PASS + 6);
        assert_eq!(
            tree.deliver_due_wakes(t + Duration::from_millis(20)),
            MAX_WAKES_PER_PASS
        );
        assert_eq!(tree.pending_wakes(), 6);
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 6);
        assert_eq!(calls.get(), MAX_WAKES_PER_PASS + 6);
    }

    #[test]
    fn overflow_never_reports_past_deadline() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_clock_now(t);
        tree.set_on_wake(root, Some(Box::new(|_, _, _| {})));
        for _ in 0..200 {
            tree.schedule_wake(root, t).unwrap();
        }

        assert_eq!(tree.deliver_due_wakes(t), MAX_WAKES_PER_PASS);
        let deadline = tree.next_wake_deadline().expect("quedan sobrantes");
        assert!(
            deadline >= t + MIN_REARM_DELAY,
            "el WaitUntil no puede ser pasado: {deadline:?} < {:?}",
            t + MIN_REARM_DELAY
        );
    }

    #[test]
    fn reentrant_delivery_is_noop() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_clock_now(t);
        let inner = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&inner);
        tree.set_on_wake(
            root,
            Some(Box::new(move |tree, _id, _signal| {
                let delivered = tree.deliver_due_wakes(t + Duration::from_millis(50));
                sink.borrow_mut().push(delivered);
            })),
        );
        tree.schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();

        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 1);
        assert_eq!(*inner.borrow(), vec![0]);
    }

    #[test]
    fn token_from_another_tree_cannot_cancel() {
        let (mut first_tree, first_root) = tree_with_root();
        let (mut second_tree, _second_root) = tree_with_root();
        let t = Instant::now();
        first_tree.set_on_wake(first_root, Some(Box::new(|_, _, _| {})));
        let token = first_tree
            .schedule_wake(first_root, t + Duration::from_millis(10))
            .unwrap();
        assert!(!second_tree.cancel_wake(token));
        assert_eq!(first_tree.pending_wakes(), 1);
        assert_eq!(
            first_tree.deliver_due_wakes(t + Duration::from_millis(20)),
            1
        );
    }

    #[test]
    fn delivery_without_mutation_does_not_bump_revision() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        tree.set_on_wake(root, Some(Box::new(|_tree, _id, _signal| {})));
        tree.schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        let revision = tree.revision();
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(20)), 1);
        assert_eq!(tree.revision(), revision);
    }

    #[test]
    fn held_wakes_do_not_deliver_or_report_deadlines_and_release_delivers_once() {
        let (mut tree, root) = tree_with_root();
        let t = Instant::now();
        let calls = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&calls);
        tree.set_on_wake(
            root,
            Some(Box::new(move |_tree, _id, _signal| {
                counter.set(counter.get() + 1);
            })),
        );
        tree.schedule_wake(root, t + Duration::from_millis(10))
            .unwrap();
        tree.hold_wakes();
        assert_eq!(tree.next_wake_deadline(), None);
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(30)), 0);
        assert_eq!(calls.get(), 0);

        tree.release_wakes();
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(30)), 1);
        assert_eq!(calls.get(), 1);
        assert_eq!(tree.deliver_due_wakes(t + Duration::from_millis(30)), 0);
        assert_eq!(tree.next_wake_deadline(), None);
    }

    #[test]
    fn window_activity_only_on_change_and_only_to_focused_internal_slot() {
        let (mut tree, root) = tree_with_root();
        tree.set_focus_policy(root, FocusPolicy::ALL);
        tree.set_focus(Some(root));
        let t = Instant::now();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        tree.set_on_wake_internal(
            root,
            Some(Box::new(move |_tree, _id, signal| {
                take_signal(&sink, signal);
            })),
        );

        // Default `true`: apagar entrega una señal; repetir no entrega.
        tree.set_window_active(false, t);
        tree.set_window_active(false, t + Duration::from_millis(1));
        tree.set_window_active(true, t + Duration::from_millis(2));
        let signals = seen.borrow();
        assert_eq!(signals.len(), 2);
        assert!(matches!(
            signals[0],
            WakeSignal::WindowActivity { active: false, .. }
        ));
        assert!(matches!(
            signals[1],
            WakeSignal::WindowActivity { active: true, .. }
        ));
        assert!(tree.window_active());
    }

    #[test]
    fn d4_metrics_simulated() {
        // Diez segundos simulados de un campo enfocado: se salta de deadline
        // en deadline sin dormir. 10 s / 530 ms ≈ 18.87 entregas.
        let (mut tree, root) = tree_with_root();
        let t0 = Instant::now();
        tree.set_clock_now(t0);
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(field.widget()));

        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        tree.compute_layout(root, viewport);
        assert!(
            !tree.needs_layout(viewport),
            "el compute deja el layout limpio"
        );

        let horizon = t0 + Duration::from_secs(10);
        let mut delivered = 0usize;
        while let Some(deadline) = tree.next_wake_deadline() {
            if deadline > horizon {
                break;
            }
            delivered += tree.deliver_due_wakes(deadline);
        }
        println!("wakes_10s={} pending={}", delivered, tree.pending_wakes());
        assert!(
            (18..=19).contains(&delivered),
            "≈1.89 wakes/s; contados {delivered}"
        );
        assert_eq!(
            tree.pending_wakes(),
            1,
            "queda el one-shot de la siguiente mitad"
        );
        assert!(
            !tree.needs_layout(viewport),
            "el tick de blink solo repinta el caret, no ensucia el layout"
        );

        tree.set_focus(None);
        assert_eq!(tree.pending_wakes(), 0);
        assert_eq!(tree.next_wake_deadline(), None);

        // Coste de programar + cancelar en un nodo: 10 000 pares.
        let (mut bench_tree, bench_root) = tree_with_root();
        let bench_t0 = Instant::now();
        bench_tree.set_clock_now(bench_t0);
        const OPS: usize = 10_000;
        let start = Instant::now();
        let mut cancelled = 0usize;
        for i in 0..OPS {
            let token = bench_tree
                .schedule_wake(bench_root, bench_t0 + Duration::from_millis(i as u64 + 1))
                .unwrap();
            if bench_tree.cancel_wake(token) {
                cancelled += 1;
            }
        }
        let ns_per_op = start.elapsed().as_nanos() / OPS as u128;
        println!("schedule+cancel ns/op={ns_per_op} (pares={OPS})");
        assert_eq!(cancelled, OPS);
        assert_eq!(bench_tree.pending_wakes(), 0);
    }
}
