//! M-07 — Overlays anclados: capa de POSICIONAMIENTO (no de montaje).
//!
//! # Contrato M-07 (overlays anclados)
//!
//! Un overlay (menú, tooltip, popover, dropdown) es un subárbol que:
//!
//! 1. **Escapa el clipping del contenedor** de su ancla. El motor recorta a
//!    los hijos de un contenedor scrolleable al content box
//!    ([`WidgetTree::build_scene`]); un overlay montado DENTRO del ancla
//!    heredaría ese recorte. Por eso el overlay se monta en una **capa
//!    root** (hermana de la UI) y este host solo lo POSICIONA: no lo monta,
//!    no lo desmonta y no le cambia el padre.
//! 2. **Se reposiciona** cuando cambia la geometría de su ancla: scroll,
//!    resize de la ventana o cambio de DPI (la viewport es LÓGICA; el DPI
//!    solo cambia su tamaño lógico). La posición se deriva del **rect
//!    absoluto** del ancla en el frame, no de una copia cacheada en píxeles
//!    de pantalla (ver [`absolute_rect`]).
//! 3. **Se ajusta al rect SEGURO**: si el placement pedido no cabe en el lado
//!    natural se FLIPEA al lado opuesto y, si tampoco cabe, se CLAMPEA al
//!    borde del área segura derivada de `viewport − root_content_insets()`
//!    (barras/cutout Android). El layout y el asentado siguen usando la
//!    viewport FULL: los insets solo recortan flip/clamp, nunca desplazan
//!    globalmente las coordenadas. En desktop/EdgeToEdge los insets son cero
//!    y el comportamiento es el histórico.
//! 4. **Se cierra si el ancla muere**: [`OverlayHost::reposition`] detecta
//!    anclas eliminadas del árbol y las expone en
//!    [`OverlayHost::dead_anchors`]; el DUEÑO del overlay (Scope/dialog/menu)
//!    decide desmontarlo. El host solo marca el overlay como oculto
//!    (`Display::None`) para que no quede flotando sobre la UI.
//! 5. **Se resuelve antes de presentar**: el host está pensado para correr
//!    en la fase POST-LAYOUT del motor
//!    ([`engine::config::PostLayoutHandler`]), que se invoca tras
//!    `compute_layout` y antes de `build_scene` con la geometría del frame ya
//!    fresca.
//!
//! # Conexión con el motor
//!
//! ```ignore
//! use std::cell::RefCell;
//! use std::rc::Rc;
//!
//! use ui::overlay::{OverlayHost, Placement};
//!
//! // El host vive con el dueño de la UI (el patrón `Rc<RefCell<_>>` del crate).
//! let host = Rc::new(RefCell::new(OverlayHost::new()));
//! host.borrow_mut().register(anchor, overlay, Placement::Below);
//!
//! let host_hook = Rc::clone(&host);
//! let config = engine::EngineConfig::default().with_post_layout(Box::new(
//!     move |tree, viewport| {
//!         host_hook.borrow_mut().reposition(tree, viewport);
//!     },
//! ));
//!
//! // En el punto del frame en que el dueño cierra overlays huérfanos:
//! let dead = host.borrow().dead_anchors();
//! ```
//!
//! `reposition` es **idempotente**: con la misma geometría no muta el árbol
//! (memo del último offset aplicado por overlay), así que puede llamarse en
//! cada frame sin coste de escena ni de layout.
//!
//! Para dueños que abren un overlay FUERA de la fase post-layout y no tienen
//! el viewport del frame a mano (p. ej. [`crate::controls::menu`]), el host
//! recuerda el último viewport visto en `reposition` y expone
//! [`OverlayHost::reposition_with_last`]: recoloca con esa geometría sin
//! esperar al siguiente frame con layout (evita el salto de primer frame).
//!
//! # Estrategia de posicionamiento (v1) — limitación documentada
//!
//! El engine **no expone (v1) una traslación paint-only por widget**: lo
//! único paint-only es [`WidgetTree::set_scroll_offset`], que está clampado a
//! `0..=scroll_max` (siempre `0` para un widget no scrolleable) y además
//! recorta a los hijos al content box, así que no sirve para mover un
//! overlay. La única vía disponible es [`WidgetTree::set_style`] con
//! `Position::Absolute` + `inset`, que **sube `layout_dirty`**.
//!
//! Consecuencia (estrategia acotada): el `set_style` de este host deja el
//! layout sucio, y el motor es EVENT-DRIVEN (solo encadena frame cuando queda
//! trabajo de presentación, no por un `layout_dirty` dejado en post-layout).
//! Confiar en un "frame siguiente" implícito dejaba el overlay pintado en su
//! posición de montaje (p. ej. el menú de demo17, hijo estático de la raíz al
//! abrirse, aparecía al fondo de la ventana y además participaba del flujo:
//! el bug de QA del ancla dentro de un scroller).
//!
//! Por eso [`OverlayHost::reposition`] **asienta el re-layout él mismo**: tras
//! aplicar un inset nuevo llama a [`WidgetTree::compute_layout`] con la
//! viewport del frame (una sola vez por cambio real de offset, acotado por el
//! memo), de modo que la geometría presentada en el frame en curso ya es la
//! definitiva. Como salir del flujo estático puede cambiar el tamaño
//! shrink-to-fit del overlay, el asentado itera como máximo
//! `MAX_SETTLE_PASSES` veces y se detiene en cuanto el memo confirma el
//! offset. Sin cambio de offset no hay mutación ni re-layout: sigue siendo
//! idempotente y barato por frame.
//!
//! # Limitaciones v1 (explícitas)
//!
//! * **Sin paint-only**: ver arriba; posicionar cuesta un `set_style` por
//!   cambio real de offset (nunca por frame) más el re-layout de asentado
//!   del mismo frame.
//! * **Sin stacking contexts completos**: hay una única capa de overlays. El
//!   host no gestiona z-order entre overlays ni entre overlay y UI; todos
//!   deben colgar de la misma capa root, hermana de la UI, para escapar el
//!   clip. El orden de pintado es el orden de hijos de esa capa.
//! * **Scroll puro no dispara el hook**: el hook del App solo corre en
//!   frames con layout fresco, y scrollear es paint-only. Para que un overlay
//!   siga el scroll de su ancla, el dueño debe llamar también a `reposition`
//!   desde su fase de frame (p. ej. `on_frame`); sigue siendo barato por el
//!   memo.
//! * **Padre del overlay**: el `inset` absoluto se resuelve contra el padding
//!   box del padre (semántica taffy/CSS). La capa root de overlays se asume
//!   full-viewport para que el ancla y el clamp compartan origen. Los insets
//!   SISTEMA de la raíz (`root_content_insets`) recortan SOLO el rect seguro
//!   de flip/clamp; el padding de usuario de un padre intermedio sigue siendo
//!   responsabilidad del dueño.
//! * **Tamaño del overlay**: el host no impone tamaño; el overlay debe
//!   definir el suyo (estilo explícito o contenido) para que el flip/clamp
//!   sean estables.
//! * **Sin gap/flechas/colisiones**: `Above`/`Below`/`Left`/`Right` tocan el
//!   borde del ancla (gap 0) y no evitan solaparse con otros overlays.

use engine::taffy::{
    Display, Position, Rect as TaffyRect, Size,
    style_helpers::{auto, length},
};
use engine::tree::{WidgetId, WidgetTree};

/// Tolerancia (px lógicos) del memo de idempotencia. El layout final ya está
/// redondeado a px enteros; el margen absorbe únicamente el ruido de coma
/// flotante de viewports fraccionales.
const EPSILON: f32 = 0.01;

/// Pasadas máximas del asentado de un overlay dentro de un mismo
/// [`OverlayHost::reposition`]: la primera aplica el inset y re-layouta, las
/// siguientes confirman el memo con el tamaño ya definitivo (posicionar un
/// overlay lo saca del flujo estático y su tamaño shrink-to-fit puede
/// cambiar). Es un tope holgado y acota el coste ante geometrías raras.
const MAX_SETTLE_PASSES: usize = 3;

/// Lado del ancla en el que se coloca el overlay.
///
/// El host puede FLIPEARLO si ese lado no cabe en el viewport (ver
/// [`OverlayHost::reposition`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Encima del ancla (borde inferior del overlay toca el superior del ancla).
    Above,
    /// Debajo del ancla (borde superior del overlay toca el inferior del ancla).
    Below,
    /// A la izquierda del ancla.
    Left,
    /// A la derecha del ancla.
    Right,
}

/// Ancla de un overlay: el widget cuya geometría gobierna su posición.
///
/// Tipado para que la API del host no acepte ids de cualquier cosa; se
/// registra con [`OverlayHost::register`] (que recibe el [`WidgetId`]
/// directamente).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayAnchor {
    /// Widget usado como referencia geométrica.
    pub widget: WidgetId,
}

impl OverlayAnchor {
    /// Envuelve un widget como ancla.
    #[must_use]
    pub fn new(widget: WidgetId) -> Self {
        Self { widget }
    }
}

impl From<WidgetId> for OverlayAnchor {
    fn from(widget: WidgetId) -> Self {
        Self { widget }
    }
}

/// Registro vivo de un overlay anclado.
#[derive(Debug)]
struct OverlayEntry {
    /// Ancla viva (o muerta, hasta que el dueño cierre).
    anchor: WidgetId,
    /// Nodo del overlay (montado por el dueño, NO por el host).
    overlay: WidgetId,
    /// Lado pedido por el dueño.
    placement: Placement,
    /// Último inset RELATIVO al padre aplicado `[x, y]` (memo de
    /// idempotencia: si el calculado coincide, no se toca el árbol). Se
    /// guarda el relativo, no la posición absoluta, para detectar también
    /// movimientos del padre del overlay.
    applied: Option<[f32; 2]>,
    /// ¿Está oculto por ancla muerta? (`Display::None` aplicado).
    hidden: bool,
    /// `display` que tenía el overlay antes de ocultarlo, para restaurarlo si
    /// el dueño lo vuelve a registrar con un ancla viva.
    saved_display: Option<Display>,
    /// Último tamaño conocido del overlay `[w, h]` (px lógicos). Se conserva
    /// para poder restaurar un overlay oculto (cuyo layout mide 0×0).
    size: [f32; 2],
}

/// Capa de overlays anclados: registra pares `ancla → overlay` y los
/// reposiciona en la fase post-layout.
///
/// No monta ni desmonta nodos: el dueño (Scope/dialog/menu) crea el overlay
/// en una capa root y lo registra aquí. Ver la doc del módulo para el
/// contrato M-07 completo y las limitaciones v1.
#[derive(Debug, Default)]
pub struct OverlayHost {
    /// Registros vivos, en orden de alta.
    entries: Vec<OverlayEntry>,
    /// Anclas muertas detectadas en el último [`Self::reposition`] (sin
    /// duplicados; snapshot, no acumulativo entre llamadas).
    dead: Vec<WidgetId>,
    /// Último viewport LÓGICO visto por [`Self::reposition`]. Permite
    /// reposicionar fuera de la fase post-layout (p. ej. al abrir un menú,
    /// donde no hay viewport a mano) reutilizando la geometría más reciente.
    /// `None` = nunca se ha reposicionado: no hay viewport conocido y
    /// [`Self::reposition_with_last`] es un no-op.
    last_viewport: Option<[f32; 2]>,
    /// Últimos insets SISTEMA de raíz vistos (`[left, top, right, bottom]`).
    /// El memo de idempotencia se invalida cuando cambian aunque la viewport
    /// no cambie: un inset nuevo puede mover el rect seguro de flip/clamp.
    last_insets: Option<[f32; 4]>,
}

impl OverlayHost {
    /// Host vacío (sin overlays registrados).
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            dead: Vec::new(),
            last_viewport: None,
            last_insets: None,
        }
    }

    /// Número de REGISTROS retenidos por el host.
    ///
    /// Cuenta entradas del registro, no overlays vivos en el árbol: un overlay
    /// o un ancla ya muertos siguen contando hasta que [`Self::reposition`]
    /// purga el overlay muerto o el dueño lo da de baja con
    /// [`Self::unregister`]. Un ancla muerta NO elimina su registro.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// ¿Host sin registros de overlay?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Registra un overlay YA MONTADO.
    ///
    /// `overlay` debe ser un nodo vivo colgado donde el llamador quiera
    /// (normalmente una capa root hermana de la UI, para escapar el clip del
    /// contenedor del ancla). Si el mismo `overlay` ya estaba registrado, se
    /// ACTUALIZA su ancla/placement y se fuerza un reposicionamiento en la
    /// próxima llamada a [`Self::reposition`].
    ///
    /// No valida los ids: un overlay/ancla muerto se detecta en
    /// `reposition` (las anclas muertas se reportan vía
    /// [`Self::dead_anchors`]; un overlay muerto se descarta del registro).
    pub fn register(&mut self, anchor: WidgetId, overlay: WidgetId, placement: Placement) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.overlay == overlay)
        {
            entry.anchor = anchor;
            entry.placement = placement;
            // Ancla/placement nuevos pueden cambiar el destino aunque el
            // size/offset anteriores coincidan: invalida el memo una vez.
            entry.applied = None;
            return;
        }
        self.entries.push(OverlayEntry {
            anchor,
            overlay,
            placement,
            applied: None,
            hidden: false,
            saved_display: None,
            size: [0.0; 2],
        });
    }

    /// Da de baja el overlay del registro. NO lo desmonta (eso es del dueño).
    pub fn unregister(&mut self, overlay: WidgetId) {
        self.entries.retain(|entry| entry.overlay != overlay);
    }

    /// Reposiciona TODOS los overlays registrados con la geometría fresca del
    /// frame. Pensado para `EngineConfig::on_post_layout`.
    ///
    /// Por cada registro:
    ///
    /// * **Overlay muerto** → se descarta del registro (el dueño ya lo
    ///   desmontó).
    /// * **Ancla muerta** (`!tree.contains`) → el overlay se oculta con
    ///   `Display::None` (una sola vez) y el ancla se acumula para
    ///   [`Self::dead_anchors`]. El dueño decide el desmonte real.
    /// * **Ancla viva** → se calcula su [`absolute_rect`], se deriva la
    ///   posición del lado pedido, se FLIPEA si no cabe y se CLAMPEA al rect
    ///   SEGURO (`viewport − root_content_insets()`). Si el offset resultante
    ///   es el mismo que el último aplicado (memo con `EPSILON`, invalidado si
    ///   cambian viewport O insets), NO se toca el árbol (idempotencia).
    ///
    /// `viewport` son las dimensiones LÓGICAS `[ancho, alto]` del frame (el
    /// mismo valor que [`engine::config::PostLayoutHandler`] entrega).
    ///
    /// La mutación de posición usa `set_style` (`Position::Absolute` +
    /// `inset`) porque el engine v1 no ofrece traslación paint-only (ver la
    /// doc del módulo). Tras aplicarla, el host **asienta el re-layout en el
    /// mismo llamado** (`settle_layout`) para que la geometría del frame en
    /// curso ya sea la definitiva: el motor event-driven no encadena un frame
    /// solo porque quede `layout_dirty`, y sin este asentado el overlay se
    /// quedaba pintado en su posición de montaje (bug de QA: menú de demo17
    /// al fondo de la ventana, con su ancla dentro de un scroller). El memo
    /// evita re-mutar y re-layoutar en bucle.
    pub fn reposition(&mut self, tree: &mut WidgetTree, viewport: [f32; 2]) {
        // Insets SISTEMA de la raíz (el engine los expone saneados; en
        // desktop/EdgeToEdge son cero). NO se mezclan con el padding de
        // usuario: el rect seguro del overlay es viewport − insets del
        // sistema.
        let insets = sanitize_insets(tree.root_content_insets());
        self.reposition_with_bounds(tree, viewport, insets);
    }

    /// Implementación con insets inyectados (tests puros, sin setter público
    /// del engine). `reposition` la llama con `tree.root_content_insets()`.
    fn reposition_with_bounds(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        insets: [f32; 4],
    ) {
        let vp = [viewport[0].max(0.0), viewport[1].max(0.0)];
        let insets = sanitize_insets(insets);
        let bounds = safe_bounds(vp, insets);
        // Invalida el memo cuando cambia la viewport O los insets, aunque el
        // viewport sea el mismo: un inset nuevo mueve el rect seguro de
        // flip/clamp. Sin cambios reales de geometría el camino sigue siendo
        // cero-mutaciones.
        let geometry_changed = self.last_viewport != Some(vp) || self.last_insets != Some(insets);
        self.last_viewport = Some(vp);
        self.last_insets = Some(insets);

        // Overlays desmontados por el dueño: fuera del registro. Un id
        // obsoleto aquí es un no-op silencioso (`contains`), no un pánico.
        self.entries.retain(|entry| tree.contains(entry.overlay));

        let mut dead = Vec::new();
        for entry in &mut self.entries {
            if !tree.contains(entry.anchor) {
                if !dead.contains(&entry.anchor) {
                    dead.push(entry.anchor);
                }
                Self::hide(tree, entry);
                continue;
            }

            // Ancla viva: el overlay pudo haberse ocultado en un frame
            // anterior y el dueño lo re-registró. Restaura su display antes
            // de medir; el tamaño del layout oculto es 0×0, así que se usa el
            // último tamaño conocido.
            if entry.hidden {
                let mut style = tree.style(entry.overlay).clone();
                style.display = entry.saved_display.take().unwrap_or(Display::Flex);
                tree.set_style(entry.overlay, style);
                entry.hidden = false;
            }

            // Asentado por pasadas acotadas: aplicar el inset cambia el
            // layout (el overlay sale del flujo), lo que puede cambiar su
            // tamaño shrink-to-fit y con él la posición de clamps/flip. La
            // pasada extra solo corre si la anterior mutó el árbol; el memo
            // corta en cuanto el offset es estable.
            for _ in 0..MAX_SETTLE_PASSES {
                let Some(overlay_rect) = absolute_rect(tree, entry.overlay) else {
                    break; // sin layout aún: nada que posicionar este frame.
                };
                let Some(anchor_rect) = absolute_rect(tree, entry.anchor) else {
                    break;
                };

                let size = [overlay_rect[2], overlay_rect[3]];
                // Un overlay recién restaurado conserva su layout oculto (0×0)
                // hasta el próximo compute: usa el último tamaño visible.
                let size = if size[0] > 0.0 || size[1] > 0.0 {
                    size
                } else {
                    entry.size
                };
                let desired = desired_position(anchor_rect, size, entry.placement, bounds);

                let Some(parent) = tree.parent(entry.overlay) else {
                    break; // descolgado (no lo layouta la raíz): no posicionable.
                };
                let Some(parent_origin) = content_origin(tree, parent) else {
                    break;
                };
                // El memo guarda el INSET RELATIVO al padre (lo que realmente
                // se escribe en el estilo), no la posición absoluta: si el
                // padre se mueve, el relativo debe cambiar aunque el destino
                // absoluto no.
                let relative = [desired[0] - parent_origin[0], desired[1] - parent_origin[1]];

                if !geometry_changed
                    && entry
                        .applied
                        .is_some_and(|applied| approx_eq(applied, relative))
                {
                    entry.size = size;
                    break; // Idempotente: misma geometría ⇒ cero mutaciones.
                }

                let mut style = tree.style(entry.overlay).clone();
                style.position = Position::Absolute;
                // El inset debe ser la posición EXACTA: un margen del overlay
                // desplazaría la caja absoluta respecto del inset calculado.
                style.margin = TaffyRect {
                    left: length(0.0),
                    right: length(0.0),
                    top: length(0.0),
                    bottom: length(0.0),
                };
                style.inset = TaffyRect {
                    left: length(relative[0]),
                    right: auto(),
                    top: length(relative[1]),
                    bottom: auto(),
                };
                tree.set_style(entry.overlay, style);

                entry.size = size;
                entry.applied = Some(relative);

                // Materializa el inset YA: el motor no encadena un frame por
                // este `layout_dirty` (ver la doc del módulo) y la escena del
                // frame en curso debe pintar la posición definitiva.
                if !settle_layout(tree, vp) {
                    break;
                }
            }
        }

        self.dead = dead;
    }

    /// Reposiciona con el ÚLTIMO viewport conocido por [`Self::reposition`].
    ///
    /// Pensado para dueños que abren un overlay FUERA de la fase post-layout y
    /// no tienen el viewport del frame a mano (p. ej. `AnchoredMenu::open`):
    /// reutiliza la geometría del último frame y evita que el overlay se
    /// pinte un frame en la posición de montaje (esquina superior izquierda).
    ///
    /// Si todavía no se ha llamado a [`Self::reposition`], no hay viewport
    /// conocido y la llamada es un no-op: el primer post-layout posicionará
    /// el overlay como siempre. Es idempotente por el mismo memo que
    /// [`Self::reposition`].
    pub fn reposition_with_last(&mut self, tree: &mut WidgetTree) {
        let Some(viewport) = self.last_viewport else {
            return;
        };
        self.reposition(tree, viewport);
    }

    /// Último viewport LÓGICO usado por [`Self::reposition`], si lo hay.
    #[must_use]
    pub fn last_viewport(&self) -> Option<[f32; 2]> {
        self.last_viewport
    }

    /// Anclas que estaban muertas en el último [`Self::reposition`].
    ///
    /// Es un snapshot (se recalcula en cada `reposition`), sin duplicados.
    /// El dueño de cada overlay debe cerrarlo/desmontarlo; el host ya lo
    /// ocultó (`Display::None`) para que no quede flotando.
    #[must_use]
    pub fn dead_anchors(&self) -> Vec<WidgetId> {
        self.dead.clone()
    }

    /// Oculta un overlay de ancla muerta (una sola vez, idempotente).
    fn hide(tree: &mut WidgetTree, entry: &mut OverlayEntry) {
        if entry.hidden {
            return;
        }
        let mut style = tree.style(entry.overlay).clone();
        entry.saved_display = Some(style.display);
        style.display = Display::None;
        tree.set_style(entry.overlay, style);
        entry.hidden = true;
        entry.applied = None;
    }
}

/// Rect ABSOLUTO `[x, y, w, h]` de un widget en px lógicos, con origen en la
/// esquina superior-izquierda de la viewport.
///
/// El motor expone `layout.location` RELATIVO AL PADRE
/// ([`WidgetTree::layout`]); este helper acumula la cadena de ancestros y
/// aplica el mismo desplazamiento por scroll que
/// [`WidgetTree::build_scene`]: al descender por un contenedor scrolleable,
/// sus hijos se pintan trasladados por `−scroll_offset` (y clipeados a su
/// content box). Así el rect coincide EXACTAMENTE con el píxel pintado del
/// ancla, que es lo que un overlay debe seguir.
///
/// Devuelve `None` si el id no pertenece al árbol, o si algún eslabón de la
/// cadena (incluido el propio widget) aún no tiene layout computado.
#[must_use]
pub fn absolute_rect(tree: &WidgetTree, id: WidgetId) -> Option<[f32; 4]> {
    if !tree.contains(id) {
        return None;
    }

    // Cadena id → raíz (padres primero). Un widget descolgado corta la
    // cadena en sí mismo: su location se mide desde el origen.
    let mut chain = Vec::new();
    let mut current = Some(id);
    while let Some(node) = current {
        chain.push(node);
        current = tree.parent(node);
    }
    chain.reverse();

    let mut origin = [0.0_f32, 0.0];
    let mut size = [0.0_f32, 0.0];
    for (index, &node) in chain.iter().enumerate() {
        let layout = tree.layout(node)?;
        origin[0] += layout.location.x;
        origin[1] += layout.location.y;
        size = [layout.size.width, layout.size.height];
        // Los hijos de un scrolleable se pintan en `absolute − offset`.
        // Aplicarlo ANTES de sumar la location del siguiente eslabón replica
        // exactamente la acumulación de `build_scene`/hit-testing.
        if index + 1 < chain.len() && tree.scrollable(node) {
            let offset = tree.scroll_offset(node);
            origin[0] -= offset[0];
            origin[1] -= offset[1];
        }
    }

    Some([origin[0], origin[1], size[0], size[1]])
}

/// Origen de pintado de los hijos DIRECTOS del widget: su rect absoluto menos
/// su propio `scroll_offset` si es scrolleable (ver [`absolute_rect`]). Es el
/// punto contra el que se resuelve el `inset` absoluto del overlay.
fn content_origin(tree: &WidgetTree, id: WidgetId) -> Option<[f32; 2]> {
    let rect = absolute_rect(tree, id)?;
    let mut origin = [rect[0], rect[1]];
    if tree.scrollable(id) {
        let offset = tree.scroll_offset(id);
        origin[0] -= offset[0];
        origin[1] -= offset[1];
    }
    Some(origin)
}

/// Materializa el layout pendiente tras posicionar un overlay, para que la
/// geometría del frame en curso sea la definitiva.
///
/// El motor es event-driven: un `set_style` de post-layout deja `layout_dirty`
/// pero NO encadena un `request_redraw`, así que esperar al "frame siguiente"
/// deja el overlay pintado en su posición de montaje (y participando del
/// flujo, como el menú de demo17 al fondo de la ventana). Comprobar
/// [`WidgetTree::needs_layout`] evita recomputar si no hay nada pendiente.
///
/// Devuelve `true` si corrió el layout (o no hacía falta, porque ya estaba
/// fresco); `false` solo si el árbol no tiene raíz o el compute falla, caso en
/// el que se corta el asentado.
fn settle_layout(tree: &mut WidgetTree, viewport: [f32; 2]) -> bool {
    let Some(root) = tree.root() else {
        return false;
    };
    let size = Size {
        width: viewport[0],
        height: viewport[1],
    };
    if !tree.needs_layout(size) {
        return true;
    }
    tree.compute_layout(root, size)
}

/// Rect seguro `[min_x, min_y, max_x, max_y]` (px lógicos) derivado de la
/// viewport y los insets SISTEMA de la raíz.
///
/// * Sanea viewport a finitos ≥ 0.
/// * Sanea insets a finitos ≥ 0 y los recorta a la dimensión del eje.
/// * Garantiza `max >= min` incluso si los insets ocupan/cruzan toda la
///   viewport (área segura de ancho/alto 0, nunca un rango invertido).
///
/// El layout y el asentado del overlay siguen usando la viewport FULL; estos
/// bounds solo gobiernan flip/clamp para no salir del área no cubierta por
/// barras/cutout.
fn safe_bounds(viewport: [f32; 2], insets: [f32; 4]) -> [f32; 4] {
    let width = finite_extent(viewport[0]);
    let height = finite_extent(viewport[1]);
    let [left, top, right, bottom] = sanitize_insets(insets);
    let min_x = left.min(width);
    let min_y = top.min(height);
    let max_x = (width - right.min(width)).max(min_x);
    let max_y = (height - bottom.min(height)).max(min_y);
    [min_x, min_y, max_x, max_y]
}

/// Posición absoluta del overlay `[x, y]` para `placement`, con flip al lado
/// opuesto si el natural no cabe en `bounds` y clamp final al rect seguro.
///
/// `bounds` es `[min_x, min_y, max_x, max_y]` (ver [`safe_bounds`]). Con
/// insets cero coincide con el clamp histórico al viewport completo.
fn desired_position(
    anchor: [f32; 4],
    size: [f32; 2],
    placement: Placement,
    bounds: [f32; 4],
) -> [f32; 2] {
    let [min_x, min_y, max_x, max_y] = bounds;
    let [ax, ay, aw, ah] = anchor;
    let [w, h] = [finite_extent(size[0]), finite_extent(size[1])];
    let mut x = ax;
    let mut y = ay;

    match placement {
        Placement::Above => {
            y = ay - h;
            // Flip a Below si el borde superior se sale y Below sí cabe.
            if y < min_y && ay + ah + h <= max_y {
                y = ay + ah;
            }
        }
        Placement::Below => {
            y = ay + ah;
            // Flip a Above si el borde inferior se sale y Above sí cabe.
            if y + h > max_y && ay - h >= min_y {
                y = ay - h;
            }
        }
        Placement::Left => {
            x = ax - w;
            // Flip a Right si se sale por la izquierda y Right sí cabe.
            if x < min_x && ax + aw + w <= max_x {
                x = ax + aw;
            }
        }
        Placement::Right => {
            x = ax + aw;
            // Flip a Left si se sale por la derecha y Left sí cabe.
            if x + w > max_x && ax - w >= min_x {
                x = ax - w;
            }
        }
    }

    // Si no cabe en NINGÚN lado, se pega al borde del rect seguro (nunca se
    // recorta contra las barras/cutout).
    [
        clamp_axis(x, w, min_x, max_x),
        clamp_axis(y, h, min_y, max_y),
    ]
}

/// Clamp de un eje a `[min, max]`, con el blindaje `max`/`min` del engine
/// (NaN/negativos → extremo inferior, exceso → tope). Si el overlay es más
/// grande que el área segura, se ancla al mínimo (no se genera un rango
/// negativo ni se paniquea).
fn clamp_axis(value: f32, size: f32, min: f32, max: f32) -> f32 {
    let min = finite_scalar(min);
    let max = finite_scalar(max).max(min);
    let size = finite_extent(size);
    let max_offset = ((max - min) - size).max(0.0);
    let upper = min + max_offset;
    let value = if value.is_finite() { value } else { min };
    value.max(min).min(upper)
}

/// Convierte una dimensión a finita ≥ 0 (NaN/infinito/negativo → 0).
fn finite_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Convierte un escalar a finito (NaN/infinito → 0).
fn finite_scalar(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Sanea los insets del sistema `[left, top, right, bottom]` a finitos ≥ 0.
fn sanitize_insets(insets: [f32; 4]) -> [f32; 4] {
    insets.map(finite_extent)
}

/// Igualdad aproximada de offsets (memo de idempotencia).
fn approx_eq(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() <= EPSILON && (a[1] - b[1]).abs() <= EPSILON
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::taffy::style_helpers::{auto, length};
    use engine::taffy::{FlexDirection, Position, Rect as TaffyRect, Size, Style};
    use engine::tree::Paint;

    /// Viewport de los tests (px lógicos).
    fn vp() -> [f32; 2] {
        [300.0, 200.0]
    }

    fn size(width: f32, height: f32) -> Size<f32> {
        Size { width, height }
    }

    /// Estilo de tamaño fijo `w×h`.
    fn fixed(w: f32, h: f32) -> Style {
        Style {
            size: Size {
                width: length(w),
                height: length(h),
            },
            ..Style::default()
        }
    }

    /// Estilo ABSOLUTO con un inset inicial; los tests de reposicionamiento
    /// lo sustituyen al llamar a `reposition`.
    fn absolute_at(left: f32, top: f32, w: f32, h: f32) -> Style {
        Style {
            position: Position::Absolute,
            inset: TaffyRect {
                left: length(left),
                right: auto(),
                top: length(top),
                bottom: auto(),
            },
            ..fixed(w, h)
        }
    }

    /// Raíz columna con un spacer flexible y un ancla `80×20` pegada al borde
    /// inferior; el overlay es hijo absoluto de la raíz.
    fn anchored_bottom_tree() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let _spacer = tree.create_widget(
            Some(root),
            Style {
                flex_grow: 1.0,
                ..Style::default()
            },
            Paint::None,
        );
        let anchor = tree.create_widget(Some(root), fixed(80.0, 20.0), Paint::None);
        let overlay =
            tree.create_widget(Some(root), absolute_at(0.0, 0.0, 50.0, 40.0), Paint::None);
        assert!(tree.compute_layout(root, size(300.0, 200.0)));
        (tree, root, anchor, overlay)
    }

    /// Raíz con ancla absoluta centrada (`40,40`, `60×30`) y overlay
    /// absoluto `50×40` en el origen.
    fn anchored_mid_tree() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let anchor =
            tree.create_widget(Some(root), absolute_at(40.0, 40.0, 60.0, 30.0), Paint::None);
        let overlay =
            tree.create_widget(Some(root), absolute_at(0.0, 0.0, 50.0, 40.0), Paint::None);
        assert!(tree.compute_layout(root, size(300.0, 200.0)));
        (tree, root, anchor, overlay)
    }

    // ------------------------------------------------------------------
    // 1. El rect absoluto acumula location de padres y aplica scroll.
    // ------------------------------------------------------------------
    #[test]
    fn absolute_rect_accumulates_parents() {
        let mut tree = WidgetTree::new();
        // Raíz con padding (10, 20): su hijo arranca desplazado.
        let root = tree.create_widget(
            None,
            Style {
                padding: TaffyRect {
                    left: length(10.0),
                    right: length(0.0),
                    top: length(20.0),
                    bottom: length(0.0),
                },
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        // Padre intermedio con padding propio (3, 4).
        let parent = tree.create_widget(
            Some(root),
            Style {
                padding: TaffyRect {
                    left: length(3.0),
                    right: length(0.0),
                    top: length(4.0),
                    bottom: length(0.0),
                },
                ..fixed(100.0, 100.0)
            },
            Paint::None,
        );
        let child = tree.create_widget(Some(parent), fixed(10.0, 10.0), Paint::None);

        assert!(tree.compute_layout(root, size(300.0, 200.0)));

        // La raíz llena la viewport en (0, 0).
        assert_eq!(absolute_rect(&tree, root), Some([0.0, 0.0, 300.0, 200.0]));
        // child = location(parent) + location(child) = (10+3, 20+4).
        assert_eq!(
            absolute_rect(&tree, child),
            Some([13.0, 24.0, 10.0, 10.0]),
            "el rect absoluto debe acumular los offsets de TODA la cadena"
        );
    }

    // ------------------------------------------------------------------
    // 2. Below sin sitio en el borde inferior → flip a Above.
    // ------------------------------------------------------------------
    #[test]
    fn below_flips_to_above_when_no_room() {
        let (mut tree, root, anchor, overlay) = anchored_bottom_tree();
        // Ancla pegada al borde inferior: y = 200 − 20 = 180.
        assert_eq!(absolute_rect(&tree, anchor), Some([0.0, 180.0, 80.0, 20.0]));

        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Below);
        host.reposition(&mut tree, vp());
        // La mutación de posición es layout-dirty (v1): el frame siguiente la
        // materializa. Simula ese frame.
        assert!(tree.compute_layout(root, size(300.0, 200.0)));

        let rect = absolute_rect(&tree, overlay).expect("overlay con layout");
        // Below pediría y=200 (fuera); Above cabe en 180−40=140.
        assert_eq!([rect[0], rect[1]], [0.0, 140.0]);
        assert!(
            rect[1] + rect[3] <= 180.0,
            "el overlay debe quedar ENCIMA del ancla (bottom {} ≤ 180)",
            rect[1] + rect[3]
        );
    }

    // ------------------------------------------------------------------
    // 3. Ancla eliminada → se reporta y el overlay se oculta.
    // ------------------------------------------------------------------
    #[test]
    fn dead_anchor_reports_and_hides() {
        let (mut tree, root, anchor, overlay) = anchored_mid_tree();
        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Below);

        tree.remove(anchor);
        host.reposition(&mut tree, vp());

        assert_eq!(host.dead_anchors(), vec![anchor]);
        assert_eq!(
            tree.style(overlay).display,
            Display::None,
            "el overlay debe ocultarse cuando su ancla muere"
        );

        // Tras el re-layout del frame, un Display::None mide 0×0.
        assert!(tree.compute_layout(root, size(300.0, 200.0)));
        let layout = tree.layout(overlay).expect("layout computado");
        assert_eq!((layout.size.width, layout.size.height), (0.0, 0.0));
    }

    // ------------------------------------------------------------------
    // 4. Segunda llamada con la misma geometría: cero mutaciones.
    // ------------------------------------------------------------------
    #[test]
    fn reposition_is_idempotent() {
        let (mut tree, _root, anchor, overlay) = anchored_mid_tree();
        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Below);

        host.reposition(&mut tree, vp());
        let revision_after_first = tree.revision();

        host.reposition(&mut tree, vp());
        assert_eq!(
            tree.revision(),
            revision_after_first,
            "la segunda llamada con la misma geometría no debe mutar el árbol"
        );
    }

    // ------------------------------------------------------------------
    // 5. Placement Right fuera del viewport → flip imposible → clamp.
    // ------------------------------------------------------------------
    #[test]
    fn clamps_to_viewport() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        // Viewport 100×100: ancho 40 en x=30.
        let anchor =
            tree.create_widget(Some(root), absolute_at(30.0, 10.0, 40.0, 10.0), Paint::None);
        // Overlay de 80: Right pediría x=70 (70+80=150 > 100) y Left no cabe
        // (30−80 < 0 y 30+40+80 > 100) → clamp a x = 100−80 = 20.
        let overlay =
            tree.create_widget(Some(root), absolute_at(0.0, 0.0, 80.0, 30.0), Paint::None);
        assert!(tree.compute_layout(root, size(100.0, 100.0)));

        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Right);
        host.reposition(&mut tree, [100.0, 100.0]);
        assert!(tree.compute_layout(root, size(100.0, 100.0)));

        let rect = absolute_rect(&tree, overlay).expect("overlay con layout");
        assert_eq!([rect[0], rect[1]], [20.0, 10.0]);
        assert!(
            rect[0] >= 0.0 && rect[0] + rect[2] <= 100.0,
            "el overlay debe quedar DENTRO del viewport: {rect:?}"
        );
        assert!(
            rect[1] >= 0.0 && rect[1] + rect[3] <= 100.0,
            "el overlay debe quedar DENTRO del viewport: {rect:?}"
        );
    }

    // ------------------------------------------------------------------
    // 6. `reposition_with_last` reutiliza el viewport del último
    //    `reposition` (y es no-op antes de conocer ninguno).
    // ------------------------------------------------------------------
    #[test]
    fn reposition_with_last_uses_last_viewport() {
        let (mut tree, _root, anchor, overlay) = anchored_mid_tree();
        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Below);

        // Sin viewport conocido no hay nada que reposicionar.
        assert_eq!(host.last_viewport(), None);
        let revision_before = tree.revision();
        host.reposition_with_last(&mut tree);
        assert_eq!(
            tree.revision(),
            revision_before,
            "sin viewport previo es un no-op"
        );

        // Un viewport estrecho fuerza flip/clamp: el memo guarda el offset
        // resultante para ESE viewport.
        let narrow = [60.0, 60.0];
        host.reposition(&mut tree, narrow);
        assert_eq!(
            host.last_viewport(),
            Some(narrow),
            "se recuerda el viewport"
        );

        let revision_after = tree.revision();
        host.reposition_with_last(&mut tree);
        assert_eq!(
            tree.revision(),
            revision_after,
            "reposition_with_last reusa el último viewport: mismo destino, cero mutaciones"
        );
    }

    // ------------------------------------------------------------------
    // 7. Coherencia paint == hit == absolute_rect para un ancla DENTRO de un
    //    contenedor scrolleado y scrolleado.
    // ------------------------------------------------------------------
    /// Árbol raíz → scroller (300×100, SCROLLABLE) con contenido de 180 px
    /// (`spacer 40` + `row → anchor 80×20` + `filler 120`).
    ///
    /// Con un offset de 30, el ancla (content y=40) se PINTA en y=10. Este es
    /// el escenario exacto de demo17: el ancla del menú vive dentro del
    /// scroller y la geometría del overlay debe seguir el píxel pintado, no
    /// las coordenadas de CONTENT del scroller.
    fn scrolled_anchor_tree() -> (WidgetTree, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let scroller = tree.create_widget(
            Some(root),
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        // `flex_shrink: 0.0` en los hijos directos del scroller: el alto de cada
        // uno es contrato, no sugerencia. Con el shrink por defecto (1.0) los
        // 180 px de contenido se encogen para caber en los 100 px del scroller,
        // no hay overflow y no queda recorrido de scroll.
        let _spacer = tree.create_widget(
            Some(scroller),
            Style {
                flex_shrink: 0.0,
                ..fixed(300.0, 40.0)
            },
            Paint::None,
        );
        let row = tree.create_widget(
            Some(scroller),
            Style {
                flex_direction: FlexDirection::Row,
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let anchor = tree.create_widget(Some(row), fixed(80.0, 20.0), Paint::None);
        let _filler = tree.create_widget(
            Some(scroller),
            Style {
                flex_shrink: 0.0,
                ..fixed(300.0, 120.0)
            },
            Paint::None,
        );

        assert!(tree.compute_layout(root, size(300.0, 200.0)));
        // Deja el offset en 30 (paint-only: no hace falta recomputar layout).
        let clamped = tree.set_scroll_offset(scroller, [0.0, 30.0]);
        assert_eq!(
            clamped,
            [0.0, 30.0],
            "el scroller tiene recorrido (180 > 100)"
        );
        (tree, scroller, anchor)
    }

    #[test]
    fn absolute_rect_inside_scroller_matches_hit_testing() {
        let (tree, _scroller, anchor) = scrolled_anchor_tree();

        let rect = absolute_rect(&tree, anchor).expect("ancla con layout");
        // abs(scroller)=0, content y del ancla = 40, offset 30 → 10.
        assert_eq!(
            rect,
            [0.0, 10.0, 80.0, 20.0],
            "absolute_rect debe acumular locations y RESTAR el scroll del ancestro"
        );

        // Coherencia paint == hit == absolute_rect: un punto en el CENTRO del
        // rect calculado pega al ancla en el hit-test del motor (la misma
        // aritmética `origin + location − scroll_offset`).
        let center = [rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0];
        assert_eq!(
            engine::input::hit_test(&tree, vp(), center),
            Some(anchor),
            "el hit-test del engine debe resolver el mismo píxel que absolute_rect: {rect:?}"
        );

        // Y un punto FUERA del rect (por encima del ancla) no lo pega: el
        // rect no está inflado ni desplazado.
        let above = [center[0], rect[1] - 5.0];
        assert_ne!(
            engine::input::hit_test(&tree, vp(), above),
            Some(anchor),
            "por encima del rect no debe pegar al ancla"
        );
    }

    // ------------------------------------------------------------------
    // 8. Regresión del bug de QA: `reposition` con el ancla dentro de un
    //    scroller deja el overlay asentado en el MISMO llamado (sin esperar
    //    a un frame extra que el motor event-driven nunca encadena).
    // ------------------------------------------------------------------
    #[test]
    fn reposition_inside_scroller_settles_same_call() {
        let (mut tree, _scroller, anchor) = scrolled_anchor_tree();
        let root = tree.root().expect("raíz del árbol");
        // Overlay absoluto hijo de la raíz, en su posición de montaje (0,0).
        let overlay =
            tree.create_widget(Some(root), absolute_at(0.0, 0.0, 50.0, 40.0), Paint::None);
        assert!(tree.compute_layout(root, size(300.0, 200.0)));

        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Below);
        // UN solo llamado, como el hook post-layout real.
        host.reposition(&mut tree, vp());

        // Sin recomputar layout a mano: el host asienta el inset en el mismo
        // llamado. El ancla se pinta en y=10..30, así que Below cae en y=30.
        let rect = absolute_rect(&tree, overlay).expect("overlay con layout");
        assert_eq!(
            [rect[0], rect[1]],
            [0.0, 30.0],
            "el overlay debe quedar pegado al borde inferior PINTADO del ancla: {rect:?}"
        );
        assert_eq!(
            absolute_rect(&tree, anchor),
            Some([0.0, 10.0, 80.0, 20.0]),
            "asentar el overlay no debe mover el ancla"
        );
    }

    // ------------------------------------------------------------------
    // 9. `len`/`is_empty` cuentan REGISTROS: re-registrar no duplica, un
    //    unregister baja la cuenta y un overlay muerto se purga solo en
    //    `reposition`.
    // ------------------------------------------------------------------
    #[test]
    fn len_counts_registrations_not_live_overlays() {
        let (mut tree, root, anchor, overlay) = anchored_mid_tree();
        let mut host = OverlayHost::new();
        assert_eq!(host.len(), 0);
        assert!(host.is_empty());

        host.register(anchor, overlay, Placement::Below);
        host.register(anchor, overlay, Placement::Above);
        assert_eq!(host.len(), 1, "re-registrar el mismo overlay no duplica");

        let second = tree.create_widget(Some(root), absolute_at(0.0, 0.0, 30.0, 20.0), Paint::None);
        host.register(anchor, second, Placement::Right);
        assert_eq!(host.len(), 2);
        assert!(!host.is_empty());

        host.unregister(overlay);
        assert_eq!(host.len(), 1, "unregister retira SOLO ese registro");

        // El overlay muerto sigue en el registro hasta que `reposition` lo
        // purga; `len` mide registros, no liveness en el árbol.
        tree.remove(second);
        assert_eq!(host.len(), 1, "len cuenta registros, no overlays vivos");
        host.reposition(&mut tree, vp());
        assert_eq!(host.len(), 0, "reposition purga el overlay muerto");
        assert!(host.is_empty());
    }

    // ------------------------------------------------------------------
    // 10. Un ancla muerta NO purga su registro (contrato existente): se
    //     reporta en `dead_anchors` y el dueño decide el `unregister`.
    // ------------------------------------------------------------------
    #[test]
    fn len_keeps_entry_with_dead_anchor_until_unregister() {
        let (mut tree, _root, anchor, overlay) = anchored_mid_tree();
        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Below);

        tree.remove(anchor);
        host.reposition(&mut tree, vp());

        assert_eq!(host.dead_anchors(), vec![anchor]);
        assert_eq!(
            host.len(),
            1,
            "el ancla muerta no purga el registro: lo cierra el dueño"
        );
        host.unregister(overlay);
        assert_eq!(host.len(), 0);
        assert!(host.is_empty());
    }

    // ------------------------------------------------------------------
    // 11. Safe bounds (insets SISTEMA): viewport − insets, robusto a
    //     viewport chico/NaN, insets enormes y overlays mayores que el área.
    // ------------------------------------------------------------------
    #[test]
    fn safe_bounds_subtract_system_insets_from_viewport() {
        assert_eq!(
            safe_bounds([300.0, 200.0], [0.0; 4]),
            [0.0, 0.0, 300.0, 200.0],
            "sin insets los bounds son el viewport completo (backcompat)"
        );
        assert_eq!(
            safe_bounds([300.0, 200.0], [0.0, 40.0, 0.0, 20.0]),
            [0.0, 40.0, 300.0, 180.0],
            "top 40 / bottom 20 recortan el rect seguro"
        );
        assert_eq!(
            safe_bounds([300.0, 200.0], [10.0, 20.0, 30.0, 40.0]),
            [10.0, 20.0, 270.0, 160.0],
            "los cuatro lados se aplican en orden [L,T,R,B]"
        );
    }

    #[test]
    fn safe_bounds_are_finite_and_never_invert_on_degenerate_inputs() {
        let tiny = safe_bounds([10.0, 5.0], [50.0, f32::NAN, -3.0, 1.0e9]);
        assert_eq!(tiny, [10.0, 0.0, 10.0, 0.0], "insets > viewport saturan");

        let nan_viewport = safe_bounds([f32::NAN, f32::INFINITY], [f32::NAN; 4]);
        assert_eq!(
            nan_viewport,
            [0.0, 0.0, 0.0, 0.0],
            "viewport/insets no finitos sanean a 0 sin paniquear"
        );

        let [min_x, min_y, max_x, max_y] = tiny;
        assert!(min_x <= max_x && min_y <= max_y, "rango nunca invertido");
    }

    #[test]
    fn desired_position_flips_inside_safe_bounds() {
        // Ancla en (40,40) 60×30; overlay 50×40. con top seguro 40, Above
        // natural y=0 no cabe y Below y=70 sí.
        assert_eq!(
            desired_position(
                [40.0, 40.0, 60.0, 30.0],
                [50.0, 40.0],
                Placement::Above,
                safe_bounds([300.0, 200.0], [0.0, 40.0, 0.0, 20.0])
            ),
            [40.0, 70.0]
        );
        // Sin insets, el mismo Above se queda en y=0 (backcompat).
        assert_eq!(
            desired_position(
                [40.0, 40.0, 60.0, 30.0],
                [50.0, 40.0],
                Placement::Above,
                safe_bounds([300.0, 200.0], [0.0; 4])
            ),
            [40.0, 0.0]
        );
    }

    #[test]
    fn desired_position_clamps_oversized_overlay_and_nan_to_safe_min() {
        let bounds = safe_bounds([100.0, 80.0], [10.0, 20.0, 10.0, 20.0]);
        assert_eq!(bounds, [10.0, 20.0, 90.0, 60.0]);
        // Overlay más grande que el área segura: se ancla al mínimo, sin
        // generar offsets negativos.
        assert_eq!(
            desired_position(
                [0.0, 0.0, 10.0, 10.0],
                [500.0, 500.0],
                Placement::Right,
                bounds
            ),
            [10.0, 20.0]
        );
        // Valores no finitos no propagan NaN al inset.
        assert_eq!(
            desired_position(
                [f32::NAN, f32::NAN, 10.0, 10.0],
                [f32::NAN, 10.0],
                Placement::Below,
                bounds
            ),
            [10.0, 20.0]
        );
    }

    // ------------------------------------------------------------------
    // 12. Reposition con bounds SISTEMA inyectados (sin setter público del
    //     engine) y memo que reacciona al cambio de insets con el MISMO
    //     viewport.
    // ------------------------------------------------------------------
    #[test]
    fn reposition_with_bounds_moves_overlay_and_memo_reacts_to_insets_change() {
        let (mut tree, _root, anchor, overlay) = anchored_mid_tree();
        let mut host = OverlayHost::new();
        host.register(anchor, overlay, Placement::Above);

        // Con top 40, Above (y=0) no cabe y flipea a Below y=70.
        host.reposition_with_bounds(&mut tree, vp(), [0.0, 40.0, 0.0, 20.0]);
        let rect = absolute_rect(&tree, overlay).expect("overlay con layout");
        assert_eq!([rect[0], rect[1]], [40.0, 70.0]);

        // Mismos bounds: cero mutaciones.
        let revision = tree.revision();
        host.reposition_with_bounds(&mut tree, vp(), [0.0, 40.0, 0.0, 20.0]);
        assert_eq!(tree.revision(), revision, "mismo inset ⇒ memo idempotente");

        // MISMO viewport, insets a cero: el memo debe re-evaluar y flipear a
        // Above y=0 aunque `last_viewport` no cambie.
        host.reposition_with_bounds(&mut tree, vp(), [0.0; 4]);
        let rect = absolute_rect(&tree, overlay).expect("overlay con layout");
        assert_eq!([rect[0], rect[1]], [40.0, 0.0]);
        assert!(
            tree.revision() > revision,
            "el cambio de insets con viewport igual debe reposicionar"
        );
    }

    // ------------------------------------------------------------------
    // 13. Ancla ABSOLUTA bajo una raíz con padding de USUARIO (mismo sistema
    //     simulado): absolute_rect no suma dos veces el padding. El absoluto
    //     usa el padding box (border 0 ⇒ origen 0), no el content box.
    // ------------------------------------------------------------------
    #[test]
    fn padded_root_absolute_anchor_rect_has_no_double_origin() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                padding: TaffyRect {
                    left: length(0.0),
                    right: length(0.0),
                    top: length(40.0),
                    bottom: length(20.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        let anchor = tree.create_widget(Some(root), absolute_at(0.0, 0.0, 80.0, 20.0), Paint::None);
        assert!(tree.compute_layout(root, size(300.0, 200.0)));

        assert_eq!(
            absolute_rect(&tree, anchor),
            Some([0.0, 0.0, 80.0, 20.0]),
            "absoluto: inset 0 desde el padding box de la raíz (border 0), \
             sin sumar el padding de usuario dos veces"
        );
    }
}
