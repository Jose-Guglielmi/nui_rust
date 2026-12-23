//! Posición de los contenedores con scroll (013-H).
//!
//! Un scroll registrado guarda su desplazamiento, su viewport y su máximo. En la
//! modalidad por elemento de referencia guarda además hasta [`MAX_ANCHORS`]
//! anclas: las filas desde la primera visible, cada una con la huella de su
//! identidad y la distancia de su borde al del viewport.
//!
//! # Identidad de una fila
//!
//! Es la misma que usa el registro para los valores de una fila: la ruta de su
//! scope, que solo existe si la clave es un entero o una
//! [`StableKey`](super::StableKey). Se guarda su huella FNV-1a de 64 bits
//! relativa al scope que registró el scroll, nunca la clave ni el contenido de
//! la fila. Una huella repetida entre las filas montadas no sirve de ancla.
//!
//! # Restauración pendiente
//!
//! Aplicar un valor guardado no mueve nada: el scroll pasa a
//! [`ScrollPhase::WaitingLayout`] y se resuelve en la fase post-layout del
//! motor, que solo corre cuando hubo layout. No hay temporizadores ni frames
//! propios. Las fases siguientes están en [`ScrollPhase`].
//!
//! Cualquier cambio del desplazamiento que no haga la restauración (gesto,
//! rueda, teclado, barra o un `scroll_to` de la app) la cancela. El ajuste del
//! motor a un máximo menor no cuenta como cambio.
//!
//! Con otro viewport la posición se aplica en proporción, salvo que solo haya
//! cambiado el largo visible y el contenido mida lo mismo: entonces la guardada
//! sigue siendo válida. Ese viewport puede ser pasajero: al recrear, Android a
//! veces informa los márgenes del sistema en dos tandas. Si vuelve el guardado
//! antes de que el usuario actúe o de que alguien mueva el scroll, se aplica la
//! posición exacta ([`Adapted`]).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::{Rc, Weak};

use engine::taffy::Display;
use engine::tree::{ScrollMode, WidgetId, WidgetTree};

use super::slot::{Applied, Data, Kind, Read, Scalar, ScrollData, Slot, Value};
use super::{Registration, RestorationRegistry, WeakRegistry, restorable_path};
use crate::UiContext;
use crate::identity::row_segment;
use crate::scope::WeakScope;
use crate::virtual_list::VirtualList;

/// Primer carácter del nombre de un scroll en la captura.
pub(super) const PREFIX: char = '\u{2}';

/// Anclas que guarda un scroll como mucho.
pub const MAX_ANCHORS: usize = 8;

/// Coordenada máxima admitida, en px lógicos. Una mayor es un dato inválido.
pub(super) const MAX_COORD: f32 = 1.0e7;

/// Tolerancia de posición en px lógicos: la misma que el motor usa para medir
/// filas y acotar el scroll.
const EPSILON: f32 = 0.5;

/// Layouts que puede tardar en asentarse un ancla encontrada. Las alturas
/// estimadas, las imágenes o los datos por páginas pueden moverla; pasado este
/// número se da por aplicada.
const MAX_SETTLES: u8 = 8;

pub(super) const KIND: Kind = Kind {
    scalar: Scalar::Scroll,
    depth: 0,
};

/// Estado de la restauración de un scroll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScrollPhase {
    /// No hay nada que restaurar.
    Idle,
    /// Hay un valor guardado y todavía no hubo layout con el scroll visible.
    WaitingLayout,
    /// Falta contenido: la lista está vacía, un [`Hold`](super::Hold) la
    /// retiene, el ancla aún no apareció o el contenido es más corto que la
    /// posición guardada. Ya se aplicó lo que se podía.
    WaitingContent,
    /// Se encontró el ancla y se aplicó, pero la posición que pide queda
    /// más allá del final: falta contenido debajo. Termina en cuanto llega o
    /// al soltar el [`Hold`](super::Hold).
    Found,
    /// Terminada: la posición quedó aplicada.
    Applied,
    /// El usuario o la app movieron el scroll antes de terminar.
    Cancelled,
    /// Se descartó sin aplicar: lista vacía al soltar el `Hold`,
    /// [`Hold::discard`](super::Hold::discard) o el scroll se desmontó.
    Discarded,
}

/// Modalidad de un scroll registrado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Position,
    Anchor,
}

/// Fila montada: dónde empieza y termina en el contenido, y su huella.
#[derive(Clone)]
struct RowPos {
    start: f32,
    end: f32,
    /// Huella de la ruta; la calcula [`ScrollCell::hashed`] solo cuando hace
    /// falta (captura o restauración), no en cada layout.
    hash: u64,
    path: Option<Rc<str>>,
}

struct Restore {
    saved: ScrollData,
    /// Desplazamiento que dejó la restauración. Otro distinto la cancela.
    expected: [f32; 2],
    settles: u8,
    last: Option<f32>,
    /// Viene del registro y cuenta en [`Stats`](super::Stats); la de una
    /// página que vuelve a mostrarse, no.
    counted: bool,
}

/// Posición aplicada con un viewport distinto del guardado.
struct Adapted {
    saved: ScrollData,
    /// Desplazamiento y máximo al aplicarla.
    offset: [f32; 2],
    max: [f32; 2],
    /// Interacciones del usuario hasta entonces.
    serial: u64,
}

/// Búsqueda de anclas en el modelo de una `VirtualList`.
struct VirtualIndex {
    /// Longitud y huella de todas las claves del modelo, en orden.
    print: (usize, u64),
    found: Vec<Option<usize>>,
}

pub(super) struct ScrollCell {
    widget: WidgetId,
    mode: Mode,
    /// Ruta del scope que registró el scroll: las huellas son relativas a ella.
    path: Rc<str>,
    scope: WeakScope,
    registry: WeakRegistry,
    address: usize,
    alive: Cell<bool>,
    applying: Cell<bool>,
    seen_layout: Cell<bool>,
    virtual_list: Cell<bool>,
    released: Cell<bool>,
    /// Soltado en un frame anterior: el siguiente `settle` decide con las
    /// filas del último layout, si ningún layout lo hizo antes.
    deciding: Cell<bool>,
    /// Estado de antes de ocultarse (página cubierta, `display: none`). El
    /// motor acota a cero un scroll sin tamaño; al mostrarse vuelve a este.
    covered: RefCell<Option<ScrollData>>,
    phase: Cell<ScrollPhase>,
    offset: Cell<[f32; 2]>,
    viewport: Cell<[f32; 2]>,
    max: Cell<[f32; 2]>,
    horizontal: Cell<bool>,
    rows: RefCell<Vec<RowPos>>,
    /// Las filas de `rows` ya tienen huella y no tienen repetidas.
    hashed: Cell<bool>,
    restore: RefCell<Option<Restore>>,
    adapted: RefCell<Option<Adapted>>,
    index: RefCell<Option<VirtualIndex>>,
}

fn axis(horizontal: bool) -> usize {
    usize::from(!horizontal)
}

/// Valor finito y dentro del formato.
fn sane(value: f32, min: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, MAX_COORD)
    } else {
        0.0
    }
}

fn sane_pair(pair: [f32; 2]) -> [f32; 2] {
    [sane(pair[0], 0.0), sane(pair[1], 0.0)]
}

/// Iguales dentro de la tolerancia, en los dos ejes.
fn near(a: [f32; 2], b: [f32; 2]) -> bool {
    (0..2).all(|axis| (a[axis] - b[axis]).abs() <= EPSILON)
}

/// FNV-1a de `parts` concatenadas, sin reunirlas.
fn hash_parts(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn relative<'a>(path: &'a str, base: &str) -> &'a str {
    match path.strip_prefix(base) {
        Some(rest) if base.is_empty() || rest.is_empty() || rest.starts_with('/') => rest,
        _ => path,
    }
}

/// ¿Está oculto o fuera del árbol? Una página cubierta usa `display: none`.
fn hidden(tree: &WidgetTree, widget: WidgetId) -> bool {
    let mut current = Some(widget);
    let mut last = widget;
    while let Some(id) = current {
        if !tree.contains(id) || tree.style(id).display == Display::None {
            return true;
        }
        last = id;
        current = tree.parent(id);
    }
    tree.root() != Some(last)
}

/// Inicio y tamaño de `widget` en el contenido de `scroll`, en el eje `axis`.
fn position(
    tree: &WidgetTree,
    widget: WidgetId,
    scroll: WidgetId,
    axis: usize,
) -> Option<(f32, f32)> {
    let size = tree.layout(widget)?.size;
    let size = if axis == 0 { size.width } else { size.height };
    let mut start = 0.0;
    let mut current = widget;
    while current != scroll {
        let location = tree.layout(current)?.location;
        start += if axis == 0 { location.x } else { location.y };
        current = tree.parent(current)?;
    }
    Some((start, size))
}

/// Quita las huellas repetidas: ninguna de esas filas sirve de ancla.
fn drop_repeated(rows: &mut Vec<RowPos>) {
    let mut seen: HashMap<u64, bool> = HashMap::with_capacity(rows.len());
    for row in rows.iter() {
        seen.entry(row.hash)
            .and_modify(|repeated| *repeated = true)
            .or_insert(false);
    }
    if seen.values().any(|repeated| *repeated) {
        rows.retain(|row| !seen[&row.hash]);
    }
}

impl ScrollCell {
    fn new(
        widget: WidgetId,
        mode: Mode,
        path: Rc<str>,
        scope: &crate::Scope,
        registry: WeakRegistry,
    ) -> Rc<Self> {
        Rc::new(Self {
            widget,
            mode,
            path,
            scope: scope.downgrade(),
            registry,
            address: address(widget),
            alive: Cell::new(true),
            applying: Cell::new(false),
            seen_layout: Cell::new(false),
            virtual_list: Cell::new(false),
            released: Cell::new(false),
            deciding: Cell::new(false),
            covered: RefCell::new(None),
            phase: Cell::new(ScrollPhase::Idle),
            offset: Cell::new([0.0; 2]),
            viewport: Cell::new([0.0; 2]),
            max: Cell::new([0.0; 2]),
            horizontal: Cell::new(false),
            rows: RefCell::new(Vec::new()),
            hashed: Cell::new(true),
            restore: RefCell::new(None),
            adapted: RefCell::new(None),
            index: RefCell::new(None),
        })
    }

    fn phase(&self) -> ScrollPhase {
        self.phase.get()
    }

    fn retire(&self) {
        self.alive.set(false);
        if self.restore.borrow_mut().take().is_some() {
            self.phase.set(ScrollPhase::Discarded);
        }
    }

    fn axis(&self) -> usize {
        axis(self.horizontal.get())
    }

    /// Lee del árbol lo que se guardará. Sin layout útil no cambia nada.
    fn observe(&self, tree: &WidgetTree) -> bool {
        if !self.alive.get() || hidden(tree, self.widget) {
            return false;
        }
        let Some(metrics) = tree.scroll_metrics(self.widget) else {
            return false;
        };
        if metrics.viewport[0] <= 0.0 && metrics.viewport[1] <= 0.0 {
            return false;
        }
        self.seen_layout.set(true);
        self.offset.set(sane_pair(metrics.offset));
        self.viewport.set(sane_pair(metrics.viewport));
        self.max.set(sane_pair(metrics.max_offset));
        let horizontal = tree.scroll_policy(self.widget).is_some_and(|policy| {
            policy.horizontal == ScrollMode::Auto && policy.vertical == ScrollMode::Disabled
        });
        self.horizontal.set(horizontal);
        true
    }

    /// Fase post-layout del motor.
    fn after_layout(&self, tree: &mut WidgetTree) {
        if self.alive.get() && self.seen_layout.get() && hidden(tree, self.widget) {
            let mut covered = self.covered.borrow_mut();
            if covered.is_none() && self.restore.borrow().is_none() {
                *covered = Some(self.current_data());
            }
            return;
        }
        if !self.observe(tree) {
            return;
        }
        if let Some(saved) = self.covered.borrow_mut().take()
            && self.restore.borrow().is_none()
        {
            self.begin_with(saved, false);
        }
        self.recover_exact(tree);
        if self.mode == Mode::Anchor && !self.virtual_list.get() {
            self.collect_rows(tree);
        }
        if self.restore.borrow().is_some() {
            self.resolve(tree);
        }
    }

    /// Filas montadas bajo el scope del registro que cuelgan de este scroll,
    /// ordenadas por posición.
    fn collect_rows(&self, tree: &WidgetTree) {
        let axis = self.axis();
        let mut rows = std::mem::take(&mut *self.rows.borrow_mut());
        rows.clear();
        self.scope.visit_rows(&mut |identity, widget| {
            let Some(widget) = widget.filter(|widget| tree.contains(*widget)) else {
                return;
            };
            let Some(path) = identity.restorable_path() else {
                return;
            };
            if let Some((start, size)) = position(tree, widget, self.widget, axis) {
                rows.push(RowPos {
                    start,
                    end: start + size,
                    hash: 0,
                    path: Some(path),
                });
            }
        });
        rows.sort_by(|a, b| a.start.total_cmp(&b.start));
        *self.rows.borrow_mut() = rows;
        self.hashed.set(false);
    }

    /// Anclas del estado actual, desde la primera fila visible.
    /// Calcula las huellas pendientes y quita las repetidas.
    fn hashed(&self) {
        if self.hashed.replace(true) {
            return;
        }
        let mut rows = self.rows.borrow_mut();
        for row in rows.iter_mut() {
            if let Some(path) = row.path.take() {
                row.hash = hash_parts(&[relative(&path, &self.path)]);
            }
        }
        drop_repeated(&mut rows);
    }

    fn anchors(&self) -> Vec<(u64, f32)> {
        self.hashed();
        let rows = self.rows.borrow();
        let offset = self.offset.get()[self.axis()];
        let first = rows.partition_point(|row| row.end <= offset);
        (rows[first..].iter())
            .take(MAX_ANCHORS)
            .map(|row| (row.hash, sane(row.start - offset, -MAX_COORD)))
            .collect()
    }

    fn live_data(&self) -> ScrollData {
        let anchored = self.mode == Mode::Anchor;
        ScrollData {
            anchored,
            horizontal: self.horizontal.get(),
            offset: self.offset.get(),
            viewport: self.viewport.get(),
            max: self.max.get(),
            anchors: if anchored { self.anchors() } else { Vec::new() },
        }
    }

    /// Lo que hay que guardar: una posición adaptada que nada cambió conserva la
    /// original, que no arrastra el redondeo ni el viewport pasajero.
    fn current_data(&self) -> ScrollData {
        match self.adapted.borrow().as_ref() {
            Some(adapted)
                if near(self.offset.get(), adapted.offset) && near(self.max.get(), adapted.max) =>
            {
                adapted.saved.clone()
            }
            _ => self.live_data(),
        }
    }

    /// Repite la restauración si volvió el viewport guardado y nadie tocó nada
    /// desde que se aplicó con otro.
    fn recover_exact(&self, tree: &WidgetTree) {
        let Some(adapted) = self.adapted.borrow_mut().take() else {
            return;
        };
        if self.restore.borrow().is_some() || tree.user_interaction_serial() != adapted.serial {
            return;
        }
        if near(self.viewport.get(), adapted.saved.viewport) {
            self.begin_with(adapted.saved, false);
        } else {
            *self.adapted.borrow_mut() = Some(adapted);
        }
    }

    /// Recibe un valor guardado: la restauración queda pendiente.
    fn begin(&self, saved: ScrollData) {
        self.covered.borrow_mut().take();
        self.begin_with(saved, true);
    }

    fn begin_with(&self, mut saved: ScrollData, counted: bool) {
        if self.mode == Mode::Position || !saved.anchored {
            saved.anchored = self.mode == Mode::Anchor && saved.anchored;
            saved.anchors.clear();
        }
        *self.restore.borrow_mut() = Some(Restore {
            saved,
            expected: self.offset.get(),
            settles: 0,
            last: None,
            counted,
        });
        *self.index.borrow_mut() = None;
        *self.adapted.borrow_mut() = None;
        self.released.set(false);
        self.deciding.set(false);
        self.phase.set(ScrollPhase::WaitingLayout);
    }

    fn finish(&self, phase: ScrollPhase) {
        let Some(restore) = self.restore.borrow_mut().take() else {
            return;
        };
        *self.index.borrow_mut() = None;
        self.phase.set(phase);
        if !restore.counted {
            return;
        }
        if let Some(registry) = self.registry.upgrade() {
            registry.count_scroll(phase);
        }
    }

    fn held(&self) -> bool {
        !self.released.get()
            && self
                .registry
                .upgrade()
                .is_some_and(|registry| registry.is_held(&self.path))
    }

    /// Mueve el scroll sin que cuente como un gesto.
    fn apply(&self, tree: &mut WidgetTree, target: [f32; 2]) {
        self.applying.set(true);
        let applied = tree.restore_scroll_offset(self.widget, sane_pair(target));
        self.applying.set(false);
        self.offset.set(applied);
        if let Some(restore) = self.restore.borrow_mut().as_mut() {
            restore.expected = applied;
        }
    }

    /// ¿Cambió solo el largo visible de `axis`, con el mismo contenido? Nada se
    /// repartió de otra forma: cada cosa sigue donde estaba.
    fn unmoved(&self, saved: &ScrollData, axis: usize) -> bool {
        let (viewport, max) = (self.viewport.get(), self.max.get());
        let across = 1 - axis;
        let content = viewport[axis] + max[axis];
        let before = saved.viewport[axis] + saved.max[axis];
        (viewport[across] - saved.viewport[across]).abs() <= EPSILON
            && (content - before).abs() <= EPSILON
    }

    /// Destino por posición y si ya se alcanza.
    fn position_target(&self, saved: &ScrollData) -> ([f32; 2], bool) {
        let (viewport, max) = (self.viewport.get(), self.max.get());
        let same = near(viewport, saved.viewport);
        let mut target = [0.0; 2];
        let mut reached = true;
        for axis in 0..2 {
            if same {
                // Mismo tamaño: un contenido más corto es que faltan datos.
                target[axis] = saved.offset[axis].min(max[axis]);
                reached &= saved.offset[axis] <= max[axis] + EPSILON;
            } else if self.unmoved(saved, axis) {
                target[axis] = saved.offset[axis].min(max[axis]);
            } else if saved.max[axis] > EPSILON {
                // Otro tamaño (rotación, ventana, densidad): misma proporción.
                let ratio = (saved.offset[axis] / saved.max[axis]).clamp(0.0, 1.0);
                target[axis] = ratio * max[axis];
            }
        }
        (target, reached)
    }

    /// Intenta aplicar la restauración pendiente con el último layout.
    fn resolve(&self, tree: &mut WidgetTree) {
        if self.held() {
            self.phase.set(ScrollPhase::WaitingContent);
            return;
        }
        let axis = self.axis();
        if self.viewport.get()[axis] <= 0.0 {
            return;
        }
        let Some((saved, last)) =
            (self.restore.borrow().as_ref()).map(|restore| (restore.saved.clone(), restore.last))
        else {
            return;
        };
        let released = self.released.get();
        let (fallback, reached) = self.position_target(&saved);
        if saved.anchored && !saved.anchors.is_empty() {
            self.hashed();
            let found = {
                let rows = self.rows.borrow();
                if rows.is_empty() {
                    drop(rows);
                    if released {
                        self.finish(ScrollPhase::Discarded);
                    } else {
                        self.phase.set(ScrollPhase::WaitingContent);
                    }
                    return;
                }
                (saved.anchors.iter()).find_map(|(hash, delta)| {
                    rows.iter()
                        .find(|row| row.hash == *hash)
                        .map(|row| row.start - delta)
                })
            };
            match found {
                Some(along) => self.settle_anchor(tree, axis, along, fallback, last),
                None => {
                    // El ancla puede estar en datos que faltan: se acerca con la
                    // posición guardada y sigue esperando.
                    self.apply(tree, fallback);
                    if released {
                        self.finish(ScrollPhase::Applied);
                        if let Some(registry) = self.registry.upgrade() {
                            registry.count_scroll_fallback();
                        }
                    } else {
                        self.phase.set(ScrollPhase::WaitingContent);
                    }
                }
            }
            return;
        }
        self.apply(tree, fallback);
        if reached || released {
            self.finish(ScrollPhase::Applied);
            if !near(self.viewport.get(), saved.viewport) {
                *self.adapted.borrow_mut() = Some(Adapted {
                    saved,
                    offset: self.offset.get(),
                    max: self.max.get(),
                    serial: tree.user_interaction_serial(),
                });
            }
        } else {
            self.phase.set(ScrollPhase::WaitingContent);
        }
    }

    fn settle_anchor(
        &self,
        tree: &mut WidgetTree,
        axis: usize,
        along: f32,
        fallback: [f32; 2],
        last: Option<f32>,
    ) {
        let mut target = fallback;
        target[axis] = along;
        self.apply(tree, target);
        let max = self.max.get()[axis];
        // Las posiciones de las filas no dependen del desplazamiento: si el
        // destino cabe, ya quedó exacto.
        let reachable = along <= max + EPSILON;
        let stable = last.is_some_and(|last| (last - along).abs() <= EPSILON);
        let settles = {
            let mut restore = self.restore.borrow_mut();
            let Some(restore) = restore.as_mut() else {
                return;
            };
            restore.last = Some(along);
            restore.settles = restore.settles.saturating_add(1);
            restore.settles
        };
        if reachable || self.released.get() || (stable && settles >= MAX_SETTLES) {
            self.finish(ScrollPhase::Applied);
        } else {
            self.phase.set(ScrollPhase::Found);
        }
    }

    /// Cambio del desplazamiento, sea de quien sea.
    fn on_scroll(&self, tree: &WidgetTree, offset: [f32; 2]) {
        if !self.alive.get() || hidden(tree, self.widget) {
            return;
        }
        self.offset.set(sane_pair(offset));
        if self.applying.get() {
            return;
        }
        let expected = match (
            self.restore.borrow().as_ref(),
            self.adapted.borrow().as_ref(),
        ) {
            (Some(restore), _) => restore.expected,
            (None, Some(adapted)) => adapted.offset,
            (None, None) => return,
        };
        // El motor acota al máximo nuevo cuando el contenido se acorta.
        let max = tree.scroll_max(self.widget);
        let moved =
            (0..2).any(|axis| (offset[axis] - expected[axis].min(max[axis])).abs() > EPSILON);
        if moved {
            self.adapted.borrow_mut().take();
            self.finish(ScrollPhase::Cancelled);
        }
    }

    /// Tras soltar un `Hold`. No decide en el acto: los datos que llegaron con
    /// la suelta pueden no estar drenados ni medidos. Lo hace la fase
    /// post-layout siguiente o, si ningún layout llega, el `settle` del frame
    /// siguiente con las filas del último layout. Devuelve si hace falta ese
    /// frame.
    fn release(&self) -> bool {
        if self.released.replace(true) {
            return false;
        }
        self.deciding.set(true);
        true
    }

    /// Segundo paso de [`release`](Self::release): una lista sin filas
    /// termina descartada, sin bucles; el resto se resuelve como tras un
    /// layout.
    fn decide(&self, tree: &mut WidgetTree) {
        if !self.deciding.replace(false) || self.restore.borrow().is_none() {
            return;
        }
        if !self.seen_layout.get() || !self.observe(tree) {
            // Oculta o sin medir: la resolverá su primer layout visible.
            return;
        }
        let anchored = (self.restore.borrow().as_ref())
            .is_some_and(|restore| restore.saved.anchored && !restore.saved.anchors.is_empty());
        if anchored && self.virtual_list.get() {
            // La lista virtual la resuelve [`ScrollRestore::virtual_list`].
            return;
        }
        self.resolve(tree);
    }

    // ------------------------------------------------------- VirtualList

    fn virtual_rows<K, H>(&self, list: &VirtualList<K, H>, prefix: &str) -> Vec<RowPos>
    where
        K: Eq + Hash + Clone + 'static,
    {
        let gap = list.options().item_gap;
        let total = list.total_height();
        list.mounted_range()
            .filter_map(|index| {
                let key = list.key_at(index)?;
                let segment = row_segment(key as &dyn Any)?;
                let start = list.offset_for_index(index)?;
                let end = list
                    .offset_for_index(index + 1)
                    .map_or(total, |next| next - gap);
                Some(RowPos {
                    start,
                    end: end.max(start),
                    hash: hash_parts(&[prefix, "/", &segment]),
                    path: None,
                })
            })
            .collect()
    }

    fn virtual_target<K, H>(&self, list: &VirtualList<K, H>, prefix: &str) -> Option<f32>
    where
        K: Eq + Hash + Clone + 'static,
    {
        let restore = self.restore.borrow();
        let saved = &restore.as_ref()?.saved;
        let keys = list.model_keys();
        let fingerprint = |key: &K| {
            row_segment(key as &dyn Any).map(|segment| hash_parts(&[prefix, "/", &segment]))
        };
        // Toda reordenación cambia la huella; con `Hash`, sin reservar memoria.
        let mut hasher = DefaultHasher::new();
        keys.hash(&mut hasher);
        let print = (keys.len(), hasher.finish());
        let mut index = self.index.borrow_mut();
        if index.as_ref().is_none_or(|index| index.print != print) {
            // Una vez por cambio del modelo, sin montar nada.
            let mut found = vec![None; saved.anchors.len()];
            let mut missing = found.len();
            for (position, key) in keys.iter().enumerate() {
                if missing == 0 {
                    break;
                }
                let Some(hash) = fingerprint(key) else {
                    continue;
                };
                for (slot, (wanted, _)) in found.iter_mut().zip(&saved.anchors) {
                    if *wanted == hash && slot.is_none() {
                        *slot = Some(position);
                        missing -= 1;
                    }
                }
            }
            *index = Some(VirtualIndex { print, found });
        }
        let found = &index.as_ref()?.found;
        (found.iter().zip(&saved.anchors)).find_map(|(position, (_, delta))| {
            position
                .and_then(|position| list.offset_for_index(position))
                .map(|start| start - delta)
        })
    }
}

// ------------------------------------------------------------------ slot

struct ScrollSlot(Rc<ScrollCell>);

impl Slot for ScrollSlot {
    fn kind(&self) -> Kind {
        KIND
    }

    fn address(&self) -> usize {
        self.0.address
    }

    fn is_alive(&self) -> bool {
        self.0.alive.get()
    }

    fn is_sensitive(&self) -> bool {
        false
    }

    fn read(&self, _max_text: usize) -> Read {
        let cell = &self.0;
        if !cell.alive.get() {
            return Read::Dead;
        }
        // Una restauración sin terminar conserva lo guardado, no la posición
        // provisional.
        if let Some(restore) = cell.restore.borrow().as_ref() {
            return Read::Value {
                value: Value {
                    some: 0,
                    data: Data::Scroll(restore.saved.clone()),
                },
                untouched: false,
            };
        }
        Read::Value {
            value: Value {
                some: 0,
                data: Data::Scroll(cell.current_data()),
            },
            untouched: !cell.seen_layout.get() && cell.phase() == ScrollPhase::Idle,
        }
    }

    fn apply(&self, value: &Value, _tree: &mut WidgetTree) -> Applied {
        match &value.data {
            Data::Scroll(saved) if self.0.alive.get() => {
                self.0.begin(saved.clone());
                if let Some(registry) = self.0.registry.upgrade() {
                    registry.track_scroll(&self.0);
                }
                Applied::Restored
            }
            Data::Scroll(_) => Applied::Dead,
            _ => Applied::Incompatible,
        }
    }
}

// ------------------------------------------------------------------- API

/// Scroll registrado en la restauración, devuelto por [`scroll`](super::scroll)
/// y [`scroll_anchor`](super::scroll_anchor). Soltarlo no lo da de baja: vive
/// lo que viva el scope que lo registró.
#[derive(Clone)]
pub struct ScrollRestore {
    cell: Option<Rc<ScrollCell>>,
    registration: Registration,
}

impl fmt::Debug for ScrollRestore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrollRestore")
            .field("registration", &self.registration)
            .field("phase", &self.phase())
            .finish()
    }
}

impl ScrollRestore {
    /// Resultado del registro.
    #[must_use]
    pub fn registration(&self) -> Registration {
        self.registration
    }

    /// Fase de la restauración.
    #[must_use]
    pub fn phase(&self) -> ScrollPhase {
        self.cell
            .as_ref()
            .map_or(ScrollPhase::Idle, |cell| cell.phase())
    }

    /// ¿Hay una restauración que todavía puede mover el scroll?
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.cell
            .as_ref()
            .is_some_and(|cell| cell.restore.borrow().is_some())
    }

    /// ¿Espera un elemento de referencia que no está entre los datos? Una lista
    /// por páginas puede usarlo para decidir si carga la siguiente; el motor
    /// nunca la pide por su cuenta.
    #[must_use]
    pub fn wants_more(&self) -> bool {
        self.cell.as_ref().is_some_and(|cell| {
            matches!(
                cell.phase(),
                ScrollPhase::WaitingContent | ScrollPhase::Found
            ) && (cell.restore.borrow().as_ref())
                .is_some_and(|restore| !restore.saved.anchors.is_empty())
        })
    }

    /// Cancela la restauración pendiente, si la hay.
    pub fn cancel(&self) {
        if let Some(cell) = &self.cell {
            cell.finish(ScrollPhase::Cancelled);
        }
    }

    /// Conecta una [`VirtualList`] que vive en este scroll. Se llama después de
    /// cada `sync` o `refine`; devuelve `true` si movió el scroll, y entonces
    /// la app vuelve a sincronizar la ventana con el desplazamiento nuevo.
    ///
    /// Las anclas se buscan por clave en el modelo, sin montar filas: una
    /// fila fuera de la ventana se encuentra igual. La lista debe tener
    /// identidad propia (`with_key`) y claves enteras o `StableKey`.
    pub fn virtual_list<K, H>(&self, tree: &mut WidgetTree, list: &VirtualList<K, H>) -> bool
    where
        K: Eq + Hash + Clone + 'static,
    {
        let Some(cell) = &self.cell else {
            return false;
        };
        if cell.mode != Mode::Anchor || !cell.alive.get() {
            return false;
        }
        cell.virtual_list.set(true);
        let Some(path) = list.keyed().scope_path() else {
            return false;
        };
        let prefix = relative(&path, &cell.path).to_owned();
        if !cell.observe(tree) {
            return false;
        }
        *cell.rows.borrow_mut() = cell.virtual_rows(list, &prefix);
        cell.hashed.set(false);
        if cell.restore.borrow().is_none() || cell.held() {
            if cell.restore.borrow().is_some() {
                cell.phase.set(ScrollPhase::WaitingContent);
            }
            return false;
        }
        let before = cell.offset.get();
        let (saved_anchored, last) = match cell.restore.borrow().as_ref() {
            Some(restore) => (
                restore.saved.anchored && !restore.saved.anchors.is_empty(),
                restore.last,
            ),
            None => return false,
        };
        if !saved_anchored {
            cell.resolve(tree);
            return cell.offset.get() != before;
        }
        if list.model_len() == 0 {
            if cell.released.get() {
                cell.finish(ScrollPhase::Discarded);
            } else {
                cell.phase.set(ScrollPhase::WaitingContent);
            }
            return false;
        }
        let saved = match cell.restore.borrow().as_ref() {
            Some(restore) => restore.saved.clone(),
            None => return false,
        };
        let (fallback, _) = cell.position_target(&saved);
        match cell.virtual_target(list, &prefix) {
            Some(along) => cell.settle_anchor(tree, cell.axis(), along, fallback, last),
            None => {
                cell.apply(tree, fallback);
                if cell.released.get() {
                    cell.finish(ScrollPhase::Applied);
                } else {
                    cell.phase.set(ScrollPhase::WaitingContent);
                }
            }
        }
        cell.offset.get() != before
    }
}

fn address(widget: WidgetId) -> usize {
    let mut hasher = DefaultHasher::new();
    widget.hash(&mut hasher);
    hasher.finish() as usize
}

pub(super) fn register(
    ui: &mut UiContext<'_>,
    id: &str,
    widget: WidgetId,
    mode: Mode,
) -> ScrollRestore {
    let disabled = ScrollRestore {
        cell: None,
        registration: Registration::Disabled,
    };
    let scope = ui.scope().clone();
    let Some(registry) = scope.restoration() else {
        return disabled;
    };
    if !ui.tree().contains(widget) {
        return ScrollRestore {
            registration: Registration::Rejected,
            ..disabled
        };
    }
    let Some(path) = restorable_path(&scope) else {
        let registration = registry.register_scroll(&scope, id, None);
        return ScrollRestore {
            registration,
            ..disabled
        };
    };
    let cell = ScrollCell::new(widget, mode, path, &scope, registry.downgrade());
    let slot: Rc<dyn Slot> = Rc::new(ScrollSlot(Rc::clone(&cell)));
    let registration = registry.register_scroll(&scope, id, Some(slot));
    if !matches!(
        registration,
        Registration::Registered | Registration::Ambiguous
    ) {
        return ScrollRestore {
            registration,
            ..disabled
        };
    }
    attach(ui.tree_mut(), &scope, &cell);
    ScrollRestore {
        cell: Some(cell),
        registration,
    }
}

/// Conecta el scroll con el layout y sus movimientos mientras viva `scope`.
fn attach(tree: &mut WidgetTree, scope: &crate::Scope, cell: &Rc<ScrollCell>) {
    connect(tree, cell);
    let retired = Rc::downgrade(cell);
    scope.on_cleanup(move || {
        if let Some(cell) = retired.upgrade() {
            cell.retire();
        }
    });
}

fn connect(tree: &mut WidgetTree, cell: &Rc<ScrollCell>) {
    cell.observe(tree);
    let weak: Weak<ScrollCell> = Rc::downgrade(cell);
    let after = weak.clone();
    let hook = tree.add_post_layout_hook(
        cell.widget,
        Box::new(move |tree, _| {
            if let Some(cell) = after.upgrade() {
                cell.after_layout(tree);
            }
        }),
    );
    let listener = tree.add_scroll_listener(
        cell.widget,
        Box::new(move |tree, offset| {
            if let Some(cell) = weak.upgrade() {
                cell.on_scroll(tree, offset);
            }
        }),
    );
    let _ = (hook, listener);
}

/// Posición de un scroll que se desmonta, para el que ocupa su lugar en el mismo
/// proceso.
#[cfg(debug_assertions)]
pub(crate) struct CarriedScroll(ScrollData);

/// Un `Scroll` de `view!` visto por el hot reload. Reutiliza la celda del
/// registro; si la app no activó la restauración, tiene una propia que no
/// trabaja hasta que recibe una posición.
#[cfg(debug_assertions)]
pub(crate) struct LiveScroll {
    cell: Rc<ScrollCell>,
    connected: Cell<bool>,
}

#[cfg(debug_assertions)]
impl LiveScroll {
    pub(super) fn new(scope: &crate::Scope, widget: WidgetId, registered: ScrollRestore) -> Self {
        let connected = Cell::new(registered.cell.is_some());
        let cell = registered.cell.unwrap_or_else(|| {
            let path = restorable_path(scope).unwrap_or_default();
            ScrollCell::new(widget, Mode::Anchor, path, scope, WeakRegistry::default())
        });
        Self { cell, connected }
    }

    /// Lo que guardaría el registro: también conoce la posición de una página
    /// tapada y la restauración que siga pendiente.
    pub(crate) fn take(&self, tree: &WidgetTree) -> Option<CarriedScroll> {
        let cell = &self.cell;
        let settled = cell.restore.borrow().is_none();
        if settled && cell.observe(tree) && !cell.virtual_list.get() {
            cell.collect_rows(tree);
        }
        let covered = cell.covered.borrow().clone();
        if let Some(data) = covered.filter(|_| settled) {
            return Some(CarriedScroll(data));
        }
        if !cell.seen_layout.get() {
            return None;
        }
        match ScrollSlot(Rc::clone(cell)).read(0) {
            Read::Value { value, .. } => match value.data {
                Data::Scroll(data) => Some(CarriedScroll(data)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Entrega la posición al scroll nuevo. Se resuelve tras su primer layout,
    /// con las reglas de una restauración. Si el código nuevo ya lo movió,
    /// manda el código.
    pub(crate) fn give(&self, tree: &mut WidgetTree, carried: CarriedScroll) {
        if tree.scroll_offset(self.cell.widget) != [0.0; 2] {
            return;
        }
        if !self.connected.replace(true) {
            connect(tree, &self.cell);
        }
        self.cell.begin_with(carried.0, false);
    }

    /// El widget se desmontó.
    pub(crate) fn retire(&self) {
        self.cell.retire();
    }
}

impl RestorationRegistry {
    pub(super) fn register_scroll(
        &self,
        scope: &crate::Scope,
        id: &str,
        slot: Option<Rc<dyn Slot>>,
    ) -> Registration {
        let id = format!("{PREFIX}{id}");
        match slot {
            Some(slot) => self.register_slot(scope, &id, || slot),
            None => {
                self.0.inner.borrow_mut().stats.unstable += 1;
                Registration::Unstable
            }
        }
    }

    fn is_held(&self, path: &str) -> bool {
        self.0
            .inner
            .try_borrow()
            .is_ok_and(|inner| inner.is_held(path))
    }

    fn track_scroll(&self, cell: &Rc<ScrollCell>) {
        if let Ok(mut inner) = self.0.inner.try_borrow_mut() {
            inner.scrolls.retain(|cell| cell.strong_count() > 0);
            inner.scrolls.push(Rc::downgrade(cell));
        }
    }

    fn count_scroll(&self, phase: ScrollPhase) {
        if let Ok(mut inner) = self.0.inner.try_borrow_mut() {
            match phase {
                ScrollPhase::Applied => inner.stats.scrolls_applied += 1,
                ScrollPhase::Cancelled => inner.stats.scrolls_cancelled += 1,
                ScrollPhase::Discarded => inner.stats.scrolls_discarded += 1,
                _ => {}
            }
        }
    }

    fn count_scroll_fallback(&self) {
        if let Ok(mut inner) = self.0.inner.try_borrow_mut() {
            inner.stats.scrolls_fallback += 1;
        }
    }

    /// Scrolls pendientes que dejó libres un `Hold`: se resuelven en este frame.
    ///
    /// Devuelve si hace falta otro frame para terminar de decidir.
    pub(super) fn release_scrolls(&self, tree: &mut WidgetTree) -> bool {
        let (deciding, released): (Vec<Rc<ScrollCell>>, Vec<Rc<ScrollCell>>) = {
            let Ok(mut inner) = self.0.inner.try_borrow_mut() else {
                return false;
            };
            let fresh = std::mem::take(&mut inner.scrolls_released);
            let deciding = std::mem::take(&mut inner.scrolls_deciding);
            if !fresh && !deciding {
                return false;
            }
            inner.scrolls.retain(|cell| cell.strong_count() > 0);
            let cells: Vec<Rc<ScrollCell>> = (inner.scrolls.iter())
                .filter_map(Weak::upgrade)
                .filter(|cell| cell.restore.borrow().is_some())
                .collect();
            let (deciding, rest): (Vec<_>, Vec<_>) =
                cells.into_iter().partition(|cell| cell.deciding.get());
            let released = if fresh {
                rest.into_iter()
                    .filter(|cell| !inner.is_held(&cell.path))
                    .collect()
            } else {
                Vec::new()
            };
            (deciding, released)
        };
        for cell in deciding {
            cell.decide(tree);
        }
        let mut again = false;
        for cell in released {
            again |= cell.release();
        }
        if again && let Ok(mut inner) = self.0.inner.try_borrow_mut() {
            inner.scrolls_deciding = true;
        }
        again
    }

    /// Descarta los scrolls pendientes bajo `path`.
    pub(super) fn discard_scrolls(&self, path: &str) {
        let cells: Vec<Rc<ScrollCell>> = match self.0.inner.try_borrow() {
            Ok(inner) => (inner.scrolls.iter())
                .filter_map(Weak::upgrade)
                .filter(|cell| super::is_under(&cell.path, path))
                .collect(),
            Err(_) => return,
        };
        for cell in cells {
            cell.finish(ScrollPhase::Discarded);
        }
    }
}
