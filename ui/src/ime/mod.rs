//! Evasión del teclado virtual (IME) reutilizable sobre un scroll externo.
//!
//! # Contrato
//!
//! Este módulo coordina dos widgets YA montados por el consumidor:
//!
//! 1. Un **contenedor scrolleable externo** ([`KeyboardAvoidance::scroll`]):
//!    el único nodo cuyo `scroll_offset` se mueve para revelar contenido.
//! 2. Un **spacer dedicado** ([`KeyboardAvoidance::spacer`]): el último
//!    descendiente de la cadena de contenido del scroll. En
//!    [`ImeInsetMode::KeyboardInset`] su alto reserva el inset REAL del
//!    teclado; en [`ImeInsetMode::ViewportResize`] se mantiene a `0`.
//!
//! El motor no necesita ningún primitivo nuevo: `engine::config::FrameInfo`
//! ya entrega [`keyboard_inset`](engine::config::FrameInfo::keyboard_inset) en
//! px LÓGICOS y de forma **independiente** de `safe_area`. Este módulo nunca
//! lee ni aplica `safe_area` y no mueve las tripas de un `TextArea` o
//! `TextField`.
//!
//! # Ownership frente a la evitación automática del motor
//!
//! Desde la evitación por defecto de Android, el motor aplica a la raíz un
//! padding inferior `base + max(safe_bottom, keyboard)` y programa un revelado
//! one-shot del foco. [`KeyboardAvoidance::update`] TOMA EL CONTROL en su
//! primer uso: llama a
//! [`WidgetTree::set_ime_auto_avoidance`](engine::tree::WidgetTree::set_ime_auto_avoidance)
//! con `false`, restaura el padding base (si había un IME aplicado) e invalida
//! layout en la misma ola, devolviendo `true` para encadenar el frame de
//! asentado. La llamada es idempotente. El helper NUNCA reactiva la evitación
//! automática, tampoco al dropearse (no implementa `Drop`): si un consumidor
//! deja de usar el helper, debe volver a habilitarla explícitamente.
//!
//! Sin este opt-out, usar el helper provocaría doble reserva (padding de raíz
//! del motor + spacer dedicado) y un revelado duplicado. Un consumidor que
//! reserve espacio a mano debe llamar al setter antes de que aparezca el
//! teclado.
//!
//! Migración Android: si la app ya aplica un inset de IME manual a la raíz o
//! depende de `adjustResize`/`ViewportResize` (la viewport ya se encoge),
//! debe llamar a `set_ime_auto_avoidance(false)` explícitamente. El helper de
//! este módulo lo hace solo en su primer `update`.
//!
//! # Modos de inset
//!
//! El modo es SIEMPRE explícito ([`KeyboardAvoidanceConfig::mode`]); el
//! módulo no lo infiere de un resize del sistema operativo ni de un cambio de
//! viewport.
//!
//! * [`ImeInsetMode::KeyboardInset`] (defecto): el spacer reserva exactamente
//!   `FrameInfo::keyboard_inset` px lógicos. Esa reserva crea el overflow que
//!   permite desplazar el contenido enfocado por encima del teclado.
//! * [`ImeInsetMode::ViewportResize`]: el spacer vale `0` porque la viewport
//!   ya se encogió con el teclado. Reservar además el inset duplicaría el
//!   espacio desplazado.
//!
//! # Política de revelado
//!
//! [`RevealPolicy`] decide cuánto se mueve el scroll cuando el widget
//! enfocado no está completamente visible. El modo `Nearest` busca el
//! movimiento MÍNIMO; si el objetivo no cabe entero, prioriza alinearlo por
//! abajo. El offset NUNCA se resetea a `0`: solo se ajusta lo necesario.
//!
//! # Contrato de composición
//!
//! `update` y `after_layout` se implementan en el submódulo privado `helper`
//! y se exponen como métodos de [`KeyboardAvoidance`]:
//!
//! ```ignore
//! pub fn update(
//!     &mut self,
//!     tree: &mut WidgetTree,
//!     frame: &engine::config::FrameInfo,
//! ) -> bool;
//!
//! pub fn after_layout(&mut self, tree: &mut WidgetTree, viewport: [f32; 2]);
//! ```
//!
//! * `update` corre desde el `on_frame` del consumidor. En su PRIMER uso
//!   deshabilita la evitación automática del árbol (ownership del espaciado;
//!   ver arriba) y devuelve `true` si esa restauración invalidó layout.
//!   Después compara `frame.keyboard_inset`, `frame.viewport` y el foco con
//!   sus memos, ajusta
//!   SOLO el alto, el `flex_shrink` y el mínimo de ancho necesario del spacer,
//!   y programa el revelado pendiente **solo con `keyboard_inset > 0`**. Al
//!   cerrar el IME (`keyboard_inset == 0`) no programa revelado: únicamente
//!   clampa el offset. Devuelve `true` si mutó el árbol (spacer), movió/clampó
//!   el scroll **y también UNA SOLA VEZ** cuando acaba de programar un
//!   pendiente que necesita layout fresco para asentarse, aunque el spacer no
//!   haya cambiado. Ese `true` encadena el frame de asentado; frames quietos
//!   con el mismo pendiente ya señalado devuelven `false` (sin bucle). Si el
//!   layout ya está fresco y hay pendiente/clamp, aplica el efecto paint-only
//!   en el mismo `update`; si está sucio, el trabajo se conserva hasta
//!   `after_layout`.
//! * `after_layout` corre desde el `on_post_layout` del consumidor, DESPUÉS
//!   del layout fresco y antes de presentar. Consume el revelado pendiente con
//!   el foco VIVO ACTUAL (nunca un target cacheado) y aplica únicamente
//!   [`WidgetTree::set_scroll_offset`] (paint-only): no llama a `set_style`,
//!   no ensucia el layout y no modifica `safe_area`. Con el teclado cerrado no
//!   revela: solo clampa el offset Y al `scroll_max` vigente **aunque no haya
//!   foco** (p. ej. al reducir el spacer), sin restaurarlo a `0` si ya era
//!   válido. El eje X se preserva salvo el clamp normal del engine si ya
//!   estaba fuera de rango.
//!
//! Ambos hooks los conecta el DUEÑO de la UI (`EngineConfig::with_frame` y
//! `EngineConfig::with_post_layout`); este módulo no se auto-instala, no crea
//! un segundo árbol y no guarda estado global. El tipo se usa en el hilo UI:
//! no declara auto traits nuevos ni promete `Send`/`Sync`; `WidgetTree` y los
//! handles de widgets comparten ese contrato de uso.
//!
//! El rect visible se calcula como la intersección del content box del scroll
//! (border box menos border y padding reales, vía `content_box_at`) con
//! `[0, 0, viewport.w, viewport.h − insetEfectivo]`. `insetEfectivo` es el
//! alto del IME en [`ImeInsetMode::KeyboardInset`] y `0` en
//! [`ImeInsetMode::ViewportResize`]; **nunca** se suma `safe_area`.
//!
//! # Precondiciones y robustez
//!
//! * `scroll` debe estar vivo, ser scrolleable y permitir desplazamiento en Y.
//!   El helper no reconfigura ejes ni `scroll_axes`; un scroller solo-X no
//!   puede revelar verticalmente.
//! * `spacer` debe estar vivo y ser descendiente ESTRICTO de `scroll`, y ser
//!   el último descendiente de su cadena de contenido (cada eslabón, último
//!   hijo de su padre).
//! * El spacer debe estar EN FLUJO: `Display::None`, `Position::Absolute` o un
//!   ancestro oculto anulan la reserva. `sync_spacer` fija `size.height` sin
//!   clamparlo; un `max_size.height` menor recorta el alto efectivo. Por eso
//!   el alto reservado NO está garantizado si el consumidor oculta/limita el
//!   spacer o su cadena. Las utilidades de `show`/`Display` que desmonten u
//!   oculten el spacer lo invalidan (o lo dejan sin efecto) y no se
//!   auto-recuperan: el consumidor debe restaurar la estructura.
//! * Taffy 0.15.1 descarta la contribución de overflow de un rect cuyo
//!   `end_extent` tenga ancho O alto `<= 0`, aunque el otro eje sea positivo.
//!   Por eso el helper garantiza un `min_size.width >= 1` lógico SOLO cuando
//!   el mínimo vigente es `auto`, `length < 1` o un porcentaje no positivo.
//!   El helper NUNCA sobrescribe el `size.width` elegido por el consumidor:
//!   escribe el mínimo, y el layout de Taffy puede elevar el ANCHO EFECTIVO
//!   del spacer a `>= 1` aunque su `width` declarado sea `0`. No es una
//!   garantía incondicional: un `max_size.width` menor (p. ej. `0`) puede
//!   recortar ese ancho efectivo. Conserva el padding y cualquier
//!   `min_size.width` `length >= 1` o porcentaje POSITIVO ya elegido. En
//!   Taffy un porcentaje es una FRACCIÓN del ancho disponible del padre
//!   (`0.5` = 50 %), así que un padre de ancho `0` deja el ancho efectivo en
//!   `0`; en ambos casos la contribución Y sigue sin estar garantizada. La
//!   regla del mínimo se aplica en los DOS modos: también en
//!   [`ImeInsetMode::ViewportResize`] y con alto `0`. Ahí no reserva Y (el
//!   spacer mide `0`), pero la escritura del mínimo PERSISTE en el estilo del
//!   spacer; el helper no la revierte al cambiar de modo.
//! * Se recomienda crear el spacer dedicado con
//!   [`engine::tree::Paint::None`] para que el área reservada no emita un
//!   rectángulo visible. Es una recomendación, NO un requisito: el helper no
//!   inspecciona el `Paint` del spacer, y un `Paint::Solid` no altera la
//!   geometría ni la reserva, solo pinta esa área.
//! * Todos los ancestros entre spacer y scroll deben PROPAGAR overflow (sin
//!   clip ni scroll propio intermedio). Con `Overflow::Hidden`/`Scroll` en
//!   medio, el alto del spacer no llega al `scroll_max` del scroll externo.
//! * Añadir un `ScrollBar` u otro hermano DESPUÉS del spacer invalida la
//!   condición de último descendiente; el consumidor debe mantener el spacer
//!   al final de la cadena o colocar el ScrollBar fuera de ella.
//! * Si hay foco, debe estar vivo y ser descendiente ESTRICTO de `scroll`;
//!   no puede ser `scroll`, ni `spacer`, ni estar dentro del subárbol del
//!   spacer. Sin foco vivo no se programa revelado.
//! * Las callbacks del consumidor pueden remover widgets entre `update` y
//!   `after_layout` (o durante un handler). Toda la implementación revalida
//!   con [`WidgetTree::contains`] antes de usar un id; un id obsoleto se
//!   descarta. Tras [`WidgetTree::set_scroll_offset`] el callback `on_scroll`
//!   puede remover nodos: el helper retorna de inmediato sin más lecturas del
//!   árbol. [`KeyboardAvoidance::is_alive`] es la comprobación barata de
//!   estructura; `update`/`after_layout` añaden `scrollable` y último
//!   descendiente.
//! * REENTRANCIA: `on_scroll` se despacha DENTRO de `set_scroll_offset`. El
//!   consumidor NO debe hacer `borrow_mut()` del `RefCell` que contiene este
//!   helper mientras `update`/`after_layout` sigue activo. Use el patrón de
//!   sacar el helper con `Option::take`/un préstamo ya resuelto antes de la
//!   llamada, o limite la callback a mutar el árbol. El helper no guarda
//!   `Rc`/`RefCell` propios ni usa `unsafe`.
//!
//! # Fuera de alcance
//!
//! No monta, desmonta, reparenta ni crea nodos; no implementa un motor de
//! scroll propio; no resetea offsets a `0`; no altera el scroll interno de un
//! campo de texto; no aplica ni mezcla `safe_area`; no ofrece traslación
//! paint-only genérica (solo `set_scroll_offset`); no promete la visibilidad
//! del caret dentro de un `TextArea` (revela el rect del foco, no su caret); y
//! no garantiza por sí solo que VoiceOver/Android consuman semántica.

mod geometry;
mod helper;
#[cfg(test)]
mod tests;

use engine::tree::{WidgetId, WidgetTree};

/// Cómo reserva espacio la UI cuando aparece el teclado virtual.
///
/// La elección es explícita: el consumidor conoce la política de su ventana.
/// Cambiar de modo no mueve el widget de sitio por sí solo; el siguiente
/// `update` reconcilia el spacer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeInsetMode {
    /// El spacer reserva el inset REAL de
    /// [`engine::config::FrameInfo::keyboard_inset`] en px lógicos. Es el modo
    /// por defecto y el que crea el overflow necesario para poder revelar el
    /// foco.
    KeyboardInset,
    /// La viewport ya se encogió por el teclado: el spacer se mantiene a `0`
    /// para no sumar dos veces el mismo espacio.
    ///
    /// Se selecciona a mano; el módulo NO deduce este modo de un resize del
    /// sistema operativo. Aunque el alto del spacer sea `0`, la regla de
    /// `min_size.width` del spacer también se aplica (ver precondiciones).
    ViewportResize,
}

/// Política para revelar el widget enfocado dentro de la zona visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealPolicy {
    /// Movimiento MÍNIMO para que el objetivo quede visible. Si el objetivo
    /// es más alto que la zona visible, prioriza alinearlo por ABAJO.
    Nearest,
    /// Alinea el borde superior del objetivo con el borde superior de la
    /// zona visible.
    Top,
    /// Alinea el borde inferior del objetivo con el borde inferior de la
    /// zona visible.
    Bottom,
}

/// Configuración de [`KeyboardAvoidance`].
///
/// Los dos campos son independientes: el modo decide cuánto espacio reserva
/// el spacer y la política decide cómo se revela el foco con el scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardAvoidanceConfig {
    /// Cómo se reserva el inset del teclado.
    pub mode: ImeInsetMode,
    /// Cómo se revela el widget enfocado.
    pub reveal_policy: RevealPolicy,
}

impl Default for KeyboardAvoidanceConfig {
    fn default() -> Self {
        Self {
            mode: ImeInsetMode::KeyboardInset,
            reveal_policy: RevealPolicy::Nearest,
        }
    }
}

/// Señal de que hay que revelar el foco en la próxima geometría fresca.
///
/// NO guarda el target: `after_layout` resuelve el foco VIVO ACTUAL con
/// [`WidgetTree::focused`] y lo valida de nuevo, de modo que un id que murió
/// entre `update` y `after_layout` nunca se usa. Sí conserva la política
/// observada al programar el revelado para que el movimiento sea determinista
/// aunque la configuración cambie dentro del mismo frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingReveal {
    /// Política vigente en el momento de programarlo.
    policy: RevealPolicy,
}

/// Coordinador de evitación del IME sobre un scroll y su spacer dedicado.
///
/// Ver el contrato del módulo para la composición, los hooks y las
/// limitaciones. Construirlo no muta el árbol: solo guarda los handles, la
/// configuración y los memos de frame.
///
/// Los campos son privados del módulo `ime`; la implementación en el
/// submódulo `ime::helper` accede a ellos sin ampliar la API pública.
#[derive(Debug)]
pub struct KeyboardAvoidance {
    /// Contenedor scrolleable externo. Debe seguir vivo y scrolleable.
    scroll: WidgetId,
    /// Spacer dedicado, último descendiente de la cadena de contenido.
    spacer: WidgetId,
    /// Modo de inset y política de revelado.
    config: KeyboardAvoidanceConfig,
    /// Último `keyboard_inset` procesado; `None` antes del primer `update`.
    ///
    /// Distinguir “nunca observado” de `0.0` permite que el primer frame
    /// reconcilie el spacer aunque el teclado esté cerrado.
    last_keyboard_inset: Option<f32>,
    /// Última viewport LÓGICA procesada; `None` antes del primer `update`.
    ///
    /// En [`ImeInsetMode::ViewportResize`] detecta resize/rotación. En
    /// [`ImeInsetMode::KeyboardInset`] también invalida la geometría visible
    /// del revelado.
    last_viewport: Option<[f32; 2]>,
    /// Foco observado en el último `update`; `None` = sin foco (o aún sin
    /// observar). Se usa para detectar transiciones y foco muerto.
    last_focus: Option<WidgetId>,
    /// Revelado programado por `update`; `after_layout` lo consume y lo
    /// limpia SIEMPRE. El target se resuelve fresco desde el foco vivo, no se
    /// cachea aquí.
    pending_reveal: Option<PendingReveal>,
    /// ¿Ya se pidió un frame para el pendiente vigente?
    ///
    /// `update` devuelve `true` una sola vez cuando el pendiente recién
    /// programado necesita un layout fresco; esta marca evita repetir ese
    /// `true` en cada frame quieto antes del asentado. Se resetea al consumir
    /// o limpiar el pendiente.
    pending_reveal_requested: bool,
}

impl KeyboardAvoidance {
    /// Crea el coordinador para un scroll y su spacer ya montados.
    ///
    /// No valida ni muta el árbol: deja el árbol intacto hasta el primer
    /// `update`, que reconcilia el spacer y los memos.
    #[must_use]
    pub fn new(scroll: WidgetId, spacer: WidgetId) -> Self {
        Self {
            scroll,
            spacer,
            config: KeyboardAvoidanceConfig::default(),
            last_keyboard_inset: None,
            last_viewport: None,
            last_focus: None,
            pending_reveal: None,
            pending_reveal_requested: false,
        }
    }

    /// Reemplaza la configuración sin tocar el árbol ni los memos.
    ///
    /// El siguiente `update` reconcilia el spacer con el modo nuevo; la
    /// política nueva se aplica a los revelados programados a partir de ese
    /// momento. Cambiar solo la política no fuerza un revelado por sí mismo.
    /// No valida los handles.
    #[must_use]
    pub fn with_config(mut self, config: KeyboardAvoidanceConfig) -> Self {
        self.config = config;
        self
    }

    /// Handle del contenedor scrolleable externo.
    #[must_use]
    pub fn scroll(&self) -> WidgetId {
        self.scroll
    }

    /// Handle del spacer dedicado.
    #[must_use]
    pub fn spacer(&self) -> WidgetId {
        self.spacer
    }

    /// ¿La estructura mínima sigue montada en este árbol?
    ///
    /// Devuelve `true` solo si `scroll` y `spacer` están vivos y `spacer` es
    /// descendiente ESTRICTO de `scroll` (nunca el mismo id). No comprueba
    /// que `scroll` sea scrolleable, que `spacer` sea el último descendiente
    /// de la cadena de contenido ni que haya foco: esas precondiciones las
    /// validan `update`/`after_layout`. Un id obsoleto o un padre muerto
    /// devuelven `false` sin paniquear.
    #[must_use]
    pub fn is_alive(&self, tree: &WidgetTree) -> bool {
        if !tree.contains(self.scroll) || !tree.contains(self.spacer) {
            return false;
        }
        if self.scroll == self.spacer {
            return false;
        }
        let mut current = tree.parent(self.spacer);
        while let Some(id) = current {
            if id == self.scroll {
                return true;
            }
            // Un padre muerto rompe la cadena: el id no es utilizable.
            if !tree.contains(id) {
                return false;
            }
            current = tree.parent(id);
        }
        false
    }
}
