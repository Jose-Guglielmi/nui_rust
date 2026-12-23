//! Implementación de frame de [`KeyboardAvoidance`].
//!
//! El helper vive separado de los tipos públicos para que `mod.rs` solo
//! conserve el contrato y el estado. No instala hooks, no crea nodos y no toca
//! `safe_area`: recibe el árbol y la geometría del frame del consumidor. Sí
//! desactiva la evitación automática del árbol en su primer `update` (toma el
//! control del espaciado; ver el contrato de `update`).

use engine::config::FrameInfo;
use engine::taffy::{Dimension, ExpandedLengthPercentageAuto, LengthPercentageAuto, Size};
use engine::tree::{WidgetId, WidgetTree, content_box_at};

use crate::overlay::absolute_rect;

use super::geometry::{intersect, reveal_delta_y};
use super::{ImeInsetMode, KeyboardAvoidance, PendingReveal};

/// Ancho mínimo lógico que el spacer dedicado debe conservar.
///
/// No sustituye el `size.width` del consumidor: solo rellena un
/// `min_size.width` ausente o insuficiente, y es Taffy quien puede elevar el
/// ancho EFECTIVO a `>= 1` (salvo que un `max_size.width` menor lo recorte).
/// Taffy 0.15.1 descarta una contribución de overflow cuyo `end_extent` tenga
/// ancho o alto `<= 0` (`common/scrollable_overflow.rs`), aunque el OTRO eje
/// sea positivo. Un spacer con `width: 0` y `height: 355` no crearía overflow;
/// este mínimo de 1 px lógico mantiene la contribución Y sin pisar el ancho
/// explícito del consumidor.
const MIN_SPACER_WIDTH: f32 = 1.0;

impl KeyboardAvoidance {
    /// Reconcilia el spacer con el inset del frame y programa/aplica el
    /// revelado del foco.
    ///
    /// Pensado para `EngineConfig::with_frame`. Pasos:
    ///
    /// 0. **Toma de ownership**: deshabilita la evitación automática del árbol
    ///    (`WidgetTree::set_ime_auto_avoidance(false)`) en la PRIMERA llamada,
    ///    antes de tocar el spacer. Si el árbol tenía un inset de IME aplicado,
    ///    esa llamada restaura el padding base e invalida layout en la misma
    ///    ola; el `true` de retorno encadena el frame de asentado. Es
    ///    idempotente y el helper NUNCA reactiva la evitación (tampoco al
    ///    dropearse: no implementa `Drop`).
    /// 1. Sanea `frame.keyboard_inset` y `frame.viewport` (no finitos → `0`,
    ///    negativos → `0`) y actualiza SIEMPRE los memos de inset/viewport/foco,
    ///    aunque los ids hayan muerto; así un id inválido no provoca trabajo
    ///    repetido en cada frame.
    /// 2. Valida la estructura: `scroll` vivo y scrolleable, `spacer` vivo y
    ///    último descendiente de la cadena de contenido. Si no se cumple,
    ///    limpia el pendiente y no muta nada.
    /// 3. Si cambió el inset, la viewport o el foco vivo **y el teclado está
    ///    visible** (`keyboard_inset > 0`), programa un pendiente de revelado
    ///    (solo si el foco actual es revelable). Con `keyboard_inset == 0`
    ///    NUNCA revela: solo aplica clamp del offset.
    /// 4. Reconcilia SOLO `size.height`, `flex_shrink = 0` y, si falta, un
    ///    `min_size.width >= 1` lógico del spacer. Preserva width, padding,
    ///    min width explícito suficiente y el resto del estilo. La regla del
    ///    mínimo se aplica en ambos modos, también en
    ///    [`ImeInsetMode::ViewportResize`] con alto `0`, y una vez escrita
    ///    persiste. Si el estilo resultante es igual al vigente no llama a
    ///    `set_style` (mutación 0 en frames quietos). Un cambio efectivo del
    ///    spacer también programa revelado, porque puede sacar el foco de la
    ///    zona visible, SALVO con el teclado cerrado (entonces solo clamp).
    /// 5. Si hay pendiente, o si el teclado se acaba de cerrar y toca hacer
    ///    clamp, y el layout NO está sucio para esta viewport, aplica el
    ///    efecto paint-only en el mismo frame. Si el layout está sucio (p. ej.
    ///    el spacer acaba de cambiar), deja el trabajo para
    ///    [`Self::after_layout`].
    /// 6. Si el pendiente acaba de programarse y necesita layout fresco,
    ///    devuelve `true` UNA SOLA VEZ para encadenar ese frame de asentado.
    ///    La marca privada `pending_reveal_requested` evita que frames quietos
    ///    con el mismo pendiente repitan el `true`.
    ///
    /// Devuelve `true` si mutó el spacer, si movió el scroll, si deshabilitó
    /// la evitación automática con efecto en layout o si pidió una sola vez el
    /// frame que asentará un pendiente recién programado. En frames quietos con
    /// el mismo pendiente ya señalado devuelve `false`; no hay bucle. No
    /// paniquea con ids obsoletos. Si el revelado paint-only dispara
    /// `on_scroll` y ese callback remueve nodos, el helper retorna sin más
    /// lecturas del árbol.
    pub fn update(&mut self, tree: &mut WidgetTree, frame: &FrameInfo) -> bool {
        // Ownership del espaciado: el árbol deja de aplicar su padding de IME
        // y su revelado automático. `revision` solo avanza si la restauración
        // cambió el layout, para encadenar el frame de asentado sin dirty
        // artificial en frames quietos.
        let revision_before = tree.revision();
        tree.set_ime_auto_avoidance(false);
        let auto_avoidance_changed = tree.revision() != revision_before;

        let inset = finite_extent(frame.keyboard_inset);
        let viewport = sanitized_viewport(frame.viewport);
        let focus = live_focus(tree);

        let changed = self.last_keyboard_inset != Some(inset)
            || self.last_viewport != Some(viewport)
            || self.last_focus != focus;
        self.last_keyboard_inset = Some(inset);
        self.last_viewport = Some(viewport);
        self.last_focus = focus;

        if !self.structure_valid(tree) {
            self.pending_reveal = None;
            self.pending_reveal_requested = false;
            return auto_avoidance_changed;
        }

        if changed {
            // Solo se programa revelado con el teclado VISIBLE. Al cerrar
            // (`inset == 0`) se descarta cualquier pendiente y se hace SOLO
            // clamp, sin mover el scroll hacia el foco/caret. En
            // `ViewportResize` el spacer mide 0 pero `keyboard_inset > 0`
            // sigue siendo la señal de visibilidad.
            self.pending_reveal = if inset > 0.0 {
                focus
                    .filter(|focus| self.focus_is_usable(tree, *focus))
                    .map(|_| PendingReveal {
                        policy: self.config.reveal_policy,
                    })
            } else {
                None
            };
            // Un pendiente nuevo es una generación nueva: puede volver a
            // pedir un frame aunque el anterior ya lo hubiera pedido.
            self.pending_reveal_requested = false;
        }

        // Cambios con el teclado cerrado solo necesitan clamp (nunca reveal).
        // También cubre el primer `update`, que inicializa los memos con
        // `inset = 0`.
        let clamp_only = changed && inset == 0.0;

        let desired_height = match self.config.mode {
            ImeInsetMode::KeyboardInset => inset,
            ImeInsetMode::ViewportResize => 0.0,
        };
        let spacer_changed = self.sync_spacer(tree, desired_height);

        // Un cambio del spacer (p. ej. un cambio de modo/inset) también puede
        // sacar el foco de la zona visible: programa revelado aunque los memos
        // de inset/viewport/foco no hayan cambiado. Con el teclado cerrado no
        // se revela: el spacer que baja solo exige clamp.
        if spacer_changed && inset > 0.0 && self.pending_reveal.is_none() {
            self.pending_reveal = focus
                .filter(|focus| self.focus_is_usable(tree, *focus))
                .map(|_| PendingReveal {
                    policy: self.config.reveal_policy,
                });
            self.pending_reveal_requested = false;
        }

        if self.pending_reveal.is_some() || clamp_only {
            if !tree.needs_layout(view_size(viewport)) {
                let scroll_changed = self.apply_scroll(tree, viewport);
                return spacer_changed || scroll_changed || auto_avoidance_changed;
            }
            if self.pending_reveal.is_some() && !self.pending_reveal_requested {
                self.pending_reveal_requested = true;
                return true;
            }
        }

        spacer_changed || auto_avoidance_changed
    }

    /// Consume el revelado pendiente y clampa el offset Y tras un layout
    /// fresco.
    ///
    /// Pensado para `EngineConfig::with_post_layout`. Es **paint-only**:
    /// únicamente puede llamar a [`WidgetTree::set_scroll_offset`]; nunca
    /// `set_style`. Si el layout aún está sucio para `viewport`, no hace nada y
    /// conserva el pendiente para la próxima pasada fresca. Con el teclado
    /// cerrado (`keyboard_inset == 0`) NO revela: solo clampa el offset al
    /// máximo vigente, preservando el pan del usuario si ya está en rango.
    ///
    /// * El target del revelado se resuelve con el foco VIVO ACTUAL
    ///   ([`WidgetTree::focused`]); un `PendingReveal` no guarda ids, así que
    ///   no puede usar un target obsoleto.
    /// * Se valida de nuevo `scroll`/`spacer`/foco. Si alguno murió, el
    ///   pendiente se descarta sin paniquear.
    /// * Clampa el offset Y al `scroll_max` vigente incluso sin foco (por
    ///   ejemplo si el spacer se redujo y el offset quedó fuera de rango), sin
    ///   restaurarlo a `0` cuando ya era válido. El eje X se conserva salvo el
    ///   clamp normal del engine si ya estaba fuera de rango.
    /// * Tras `set_scroll_offset`, `on_scroll` puede remover el scroll o el
    ///   spacer: no se vuelve a leer el árbol después de esa llamada. Esa
    ///   callback NO debe reborrow el `RefCell` que contiene este helper
    ///   mientras el método está activo; sáquelo con `Option::take` o use otro
    ///   ownership. El helper no guarda `Rc`/`RefCell` ni usa `unsafe`.
    pub fn after_layout(&mut self, tree: &mut WidgetTree, viewport: [f32; 2]) {
        let viewport = sanitized_viewport(viewport);
        if tree.needs_layout(view_size(viewport)) {
            // Geometría no fresca: no se revela ni se clampa contra un máximo
            // viejo. El pendiente sobrevive hasta el post-layout real.
            return;
        }
        if !self.structure_valid(tree) {
            self.pending_reveal = None;
            self.pending_reveal_requested = false;
            return;
        }
        let _ = self.apply_scroll(tree, viewport);
    }

    /// ¿Siguen vivos scroll/spacer, con scroll scrolleable y spacer último
    /// descendiente de la cadena de contenido del scroll?
    fn structure_valid(&self, tree: &WidgetTree) -> bool {
        self.is_alive(tree)
            && tree.scrollable(self.scroll)
            && is_last_descendant_of(tree, self.scroll, self.spacer)
    }

    /// ¿El foco actual cumple las precondiciones de revelado?
    fn focus_is_usable(&self, tree: &WidgetTree, focus: WidgetId) -> bool {
        self.structure_valid(tree)
            && focus != self.scroll
            && focus != self.spacer
            && !is_strict_descendant(tree, self.spacer, focus)
            && is_strict_descendant(tree, self.scroll, focus)
    }

    /// Ajusta SOLO el alto, `flex_shrink` y el mínimo de ancho necesario del
    /// spacer. Devuelve `true` si el estilo cambió.
    ///
    /// El `size.width` elegido por el consumidor NUNCA se sobrescribe: el
    /// helper escribe como mucho `min_size.width`, y el layout de Taffy puede
    /// elevar con él el ancho EFECTIVO del spacer a `>= 1` (sujeto a
    /// `max_size.width` y al ancho del padre). Ese mínimo solo se escribe
    /// cuando el vigente es `auto`, un `length < 1` o un porcentaje no
    /// positivo. Un `length >= 1` o un porcentaje POSITIVO se conservan tal
    /// cual: en Taffy el porcentaje es una fracción del ancho disponible del
    /// padre (`0.5` = 50 %), no px, así que un padre de ancho 0 (o un
    /// `max_size.width: 0`) puede dejar el ancho efectivo en 0; esta
    /// limitación queda documentada en el módulo.
    ///
    /// La regla del mínimo se aplica en AMBOS modos y con cualquier alto,
    /// incluido [`ImeInsetMode::ViewportResize`] con `height = 0`: ese modo no
    /// reserva Y, pero la mutación del mínimo PERSISTE en el estilo del
    /// spacer; el helper no la revierte al cambiar de modo ni al cerrar el
    /// teclado.
    fn sync_spacer(&self, tree: &mut WidgetTree, height: f32) -> bool {
        let current = tree.style(self.spacer);
        let desired_height = Dimension::length(height);
        let min_width_ok = min_width_is_sufficient(current.min_size.width);
        if current.size.height == desired_height && current.flex_shrink == 0.0 && min_width_ok {
            return false;
        }
        let mut next = current.clone();
        next.size.height = desired_height;
        next.flex_shrink = 0.0;
        if !min_width_ok {
            next.min_size.width = LengthPercentageAuto::length(MIN_SPACER_WIDTH);
        }
        tree.set_style(self.spacer, next);
        true
    }

    /// Aplica, si hace falta, un único `set_scroll_offset` paint-only.
    ///
    /// Clampa Y al máximo y, si hay pendiente, calcula el delta de revelado
    /// contra el content box visible. No tiene lecturas del árbol después de
    /// la mutación: `on_scroll` puede remover ids.
    fn apply_scroll(&mut self, tree: &mut WidgetTree, viewport: [f32; 2]) -> bool {
        if !self.structure_valid(tree) {
            self.pending_reveal = None;
            self.pending_reveal_requested = false;
            return false;
        }

        let old = tree.scroll_offset(self.scroll);
        let max_y = finite_extent(tree.scroll_max(self.scroll)[1]);
        let base_y = finite_extent(old[1]).min(max_y);

        // El pendiente se consume SIEMPRE, incluso si el foco murió o no hay
        // geometría: un pendiente sin efecto no debe quedar vivo para siempre.
        let pending = self.pending_reveal.take();
        self.pending_reveal_requested = false;
        let revealed_y = pending.and_then(|pending| {
            let visible = self.visible_bounds(tree, viewport)?;
            let focus = live_focus(tree)?;
            if !self.focus_is_usable(tree, focus) {
                return None;
            }
            let mut target = absolute_rect(tree, focus)?;
            // Si el offset previo estaba fuera del máximo, se revela contra la
            // geometría que tendrá al clamparse, no contra la sobre-scrolleada.
            target[1] += old[1] - base_y;
            let delta = reveal_delta_y(target, visible, pending.policy);
            if delta.is_finite() {
                Some((base_y + delta).max(0.0).min(max_y))
            } else {
                None
            }
        });
        let candidate_y = revealed_y.unwrap_or(base_y);

        if candidate_y == old[1] {
            return false;
        }

        // Punto único de mutación. `set_scroll_offset` clampa X/Y y puede
        // despachar `on_scroll`; no se toca el árbol después de la llamada.
        let _ = tree.set_scroll_offset(self.scroll, [old[0], candidate_y]);
        true
    }

    /// Intersección del content box del scroll con la viewport visible.
    ///
    /// El content box descuenta border y padding reales del layout; la
    /// viewport se recorta por el inset efectivo del modo. Nunca usa
    /// `safe_area`.
    fn visible_bounds(&self, tree: &WidgetTree, viewport: [f32; 2]) -> Option<[f32; 4]> {
        let rect = absolute_rect(tree, self.scroll)?;
        let layout = tree.layout(self.scroll)?;
        let content = content_box_at([rect[0], rect[1]], layout);
        let height = (viewport[1] - self.effective_inset()).max(0.0);
        intersect(content, [0.0, 0.0, viewport[0], height])
    }

    /// Inset que recorta la viewport visible. Nunca incluye `safe_area`.
    fn effective_inset(&self) -> f32 {
        match self.config.mode {
            ImeInsetMode::KeyboardInset => finite_extent(self.last_keyboard_inset.unwrap_or(0.0)),
            ImeInsetMode::ViewportResize => 0.0,
        }
    }
}

/// Foco actual solo si sigue vivo en el árbol.
fn live_focus(tree: &WidgetTree) -> Option<WidgetId> {
    tree.focused().filter(|id| tree.contains(*id))
}

/// `true` si `node` es descendiente ESTRICTO de `ancestor`.
///
/// Nunca paniquea: corta si un eslabón murió. Un id igual no cuenta.
fn is_strict_descendant(tree: &WidgetTree, ancestor: WidgetId, node: WidgetId) -> bool {
    if ancestor == node || !tree.contains(ancestor) || !tree.contains(node) {
        return false;
    }
    let mut current = tree.parent(node);
    while let Some(id) = current {
        if id == ancestor {
            return true;
        }
        if !tree.contains(id) {
            return false;
        }
        current = tree.parent(id);
    }
    false
}

/// ¿`node` es el último descendiente de `ancestor` en el orden de hijos?
///
/// Recorre la cadena `node → ancestor` y exige que cada eslabón sea el último
/// hijo de su padre. Así el spacer queda al final del contenido, sin hermanos
/// posteriores en ningún nivel.
fn is_last_descendant_of(tree: &WidgetTree, ancestor: WidgetId, node: WidgetId) -> bool {
    if ancestor == node || !tree.contains(ancestor) || !tree.contains(node) {
        return false;
    }
    let mut current = node;
    loop {
        let Some(parent) = tree.parent(current) else {
            return false;
        };
        if !tree.contains(parent) || tree.children(parent).last() != Some(&current) {
            return false;
        }
        if parent == ancestor {
            return true;
        }
        current = parent;
    }
}

/// ¿El mínimo de ancho ya garantiza una contribución de overflow positiva?
///
/// `Length >= 1` es suficiente. Un porcentaje POSITIVO se conserva: en Taffy
/// es una fracción del ancho disponible del padre (`0.5` = 50 %), no px, y
/// puede resolver a `0` si el padre mide `0`; aun así no se reescribe. El
/// resto (`auto`, `length < 1` o porcentaje no positivo) no garantiza ancho
/// efectivo.
fn min_width_is_sufficient(min_width: LengthPercentageAuto) -> bool {
    match min_width.expand() {
        ExpandedLengthPercentageAuto::Length(px) => px.is_finite() && px >= MIN_SPACER_WIDTH,
        ExpandedLengthPercentageAuto::Percent(fraction) => fraction.is_finite() && fraction > 0.0,
        ExpandedLengthPercentageAuto::Auto => false,
    }
}

/// Sanea una dimensión/inset: no finitos y negativos → `0`.
fn finite_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Sanea una viewport lógica a dos componentes finitas ≥ 0.
fn sanitized_viewport(viewport: [f32; 2]) -> [f32; 2] {
    [finite_extent(viewport[0]), finite_extent(viewport[1])]
}

/// Viewport lógica como `taffy::Size` para [`WidgetTree::needs_layout`].
fn view_size(viewport: [f32; 2]) -> Size<f32> {
    Size {
        width: viewport[0],
        height: viewport[1],
    }
}
