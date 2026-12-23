//! Input (Fase 4): hit-testing y traducción de `WindowEvent` de winit a
//! eventos semánticos (hover, click, scroll, focus).
//!
//! # Modelo de eventos
//!
//! [`InputState`] consume [`winit::event::WindowEvent`] crudos y los convierte
//! en semántica de UI sobre el [`WidgetTree`]:
//!
//! * **Hover** — `CursorMoved` hace hit-testing del cursor (físico→lógico con
//!   el scale factor: `position / scale`); un CAMBIO de objetivo RESUELTO
//!   dispara hover-leave (anterior) ANTES que hover-enter (nuevo, orden DOM
//!   estándar). `CursorLeft` limpia el hover. El cursor visual es
//!   `CursorIcon::Pointer` cuando el hit crudo (o un ancestro suyo) tiene
//!   handler de click o hay un scrolleable en su cadena, y
//!   `CursorIcon::Default` en el resto; [`InputState`] solo reporta el cambio
//!   ([`InputOutcome::cursor_changed`]) — la app lo aplica SOLO entonces, no
//!   en cada evento.
//! * **Click** — `MouseInput` izquierdo Pressed fija `pressed` (hit CRUDO) y
//!   el **focus** (click-to-focus: el hit crudo recibe el foco si es
//!   ENFOCABLE — o su ancestro enfocable más cercano). **CAMBIO DE CONTRATO
//!   M-06 (ratón):** si nada de su cadena acepta foco pero el objetivo es
//!   fondo INERTE ([`is_background_target`]: sin ancestro clicable ni
//!   arrastrable), el press limpia el foco con `set_focus(None)` y dispara
//!   los `blur` existentes; un control clicable/arrastrable no enfocable
//!   conserva el foco, y press sin objetivo lo limpia. El `Released` dispara el handler
//!   `on_click` UNA sola vez si el cursor resuelve al MISMO objetivo del
//!   press: press en A + release en B (o fuera) NO hace click (semántica
//!   estándar). Si el objetivo tiene handler CON POSICIÓN
//!   ([`WidgetTree::set_on_click_at`]), tras el clásico se invoca también con
//!   el cursor en px LÓGICOS de ventana ([`WidgetTree::invoke_on_click_at`]);
//!   ambos coexisten y los dos se disparan. El botón derecho de macOS tiene
//!   su propia rama (menú contextual, ver abajo); el resto de botones ≠ Left
//!   se ignoran en v1. La elegibilidad de
//!   FOCO (`focusable`, ver [`WidgetTree::set_focusable`]) es SOLO del
//!   auto-foco: el hit-test y el dispatch siguen funcionando en widgets no
//!   enfocables (un label puede ser clicable sin robar el foco).
//! * **Click/hover v2 (bubbling v1)** — el DISPATCH resuelve al ancestro más
//!   cercano con handler ([`WidgetTree::click_ancestor_or_self`] /
//!   [`WidgetTree::hover_ancestor_or_self`]): pulsar el texto de un botón
//!   dispara el click/hover del contenedor. El FOCUS sigue yendo al hit
//!   CRUDO (click-to-focus) y el hit-test no cambia: la resolución es solo
//!   de despacho, no de objetivo.
//! * **Menú contextual de macOS (W5b)** — el `MouseInput` Right Pressed
//!   resuelve el ancestro más cercano con handler de menú contextual
//!   (`on_context_menu`, ranura SEPARADA del click izquierdo) y lo invoca
//!   UNA vez con la posición LÓGICA actual. No toca foco, hover, `pressed`,
//!   drag ni la semántica del click izquierdo; el release de Right es no-op.
//!   Sin handler en la cadena no hay efecto ni repaint. En builds que no son
//!   macOS (ni tests) los botones ≠ Left conservan el no-op histórico.
//! * **Drag v1 (Fase 9, ratón)** — el Press captura al ancestro más cercano
//!   con handler `on_drag` ([`WidgetTree::drag_ancestor_or_self`]; el
//!   scrolleable NO cuenta): el primer movimiento que supera el slop de 4 px
//!   ([`DRAG_SLOP_PX`](crate::drag::DRAG_SLOP_PX)) dispara
//!   [`DragPhase::Started`](crate::drag::DragPhase::Started) y SUPRIME el
//!   click de ese ciclo; cada movimiento posterior dispara `Moved` (delta
//!   del evento + total desde el inicio) y el release dispara `Ended` sin
//!   click. La captura vive en el widget presionado: sigue recibiendo
//!   eventos aunque el cursor salga de sus bounds. `CursorLeft` con drag
//!   activo hace COMMIT ([`DragPhase::Ended`](crate::drag::DragPhase::Ended)
//!   en la última posición conocida: winit no entrega release fuera de la
//!   ventana). Solo ratón: `on_drag` NO se amplía a touch; el drag táctil
//!   opt-in vive en su ranura separada `on_touch_drag` (S0).
//! * **Wheel** — rueda 2D con ROUTING AXIS-AWARE y ENCADENADO (1E D5): cada
//!   eje del delta recorre los scrollers elegibles desde el hit hacia la
//!   raíz; cada uno consume lo que puede
//!   ([`scroll_by`](crate::tree::WidgetTree::scroll_by)) y el remanente sigue
//!   al siguiente ancestro CON CAPACIDAD en esa dirección (se saltan los que
//!   están en su límite o sin overflow). Nunca se aplica dos veces el mismo
//!   delta y los ejes son independientes (pueden consumir contenedores
//!   distintos — un timeline horizontal dentro de una app vertical scrollea
//!   la APP con la rueda vertical). `LineDelta` y>0 = scroll hacia arriba (el
//!   offset DISMINUYE); `PixelDelta` va en px físicos y se pasa a lógicos.
//!   **CAMBIO DE CONTRATO:** reemplaza el "sin cascada" de la v1 (ver
//!   `docs/phase-01/1e-scroll-architecture.md` §5). El PAN táctil conserva
//!   su routing por eje SIN chaining: mantiene el latch por gesto y no
//!   traspasa el remanente a un ancestro a mitad del pan.
//! * **Fling táctil v1** — un `Touch::Ended` de un PAN con muestras recientes
//!   (ventana de 100 ms, última muestra ≤ 40 ms) arranca momentum por eje con
//!   routing axis-aware y estado vivo
//!   (`nearest_scrollable_for_axis`). La velocidad del offset es el NEGATIVO
//!   de la del dedo y decae `e^(−4·t)`; `poll_scroll_fling` integra ticks de
//!   [`set_scroll_offset`](crate::tree::WidgetTree::set_scroll_offset), sin
//!   layout/bounce/chaining. Un nuevo `Started`, la rueda, un press de ratón
//!   o [`InputState::cancel_touch_gestures`] cancelan el momentum. Tap,
//!   microdrag, gesto lento/stale y capturas S0 NO lo activan.
//! * **Indicador NATIVO (N2, ratón)** — el press busca en la cadena del hit
//!   CRUDO hacia la raíz el scroller más interno cuyo thumb visible
//!   ([`WidgetTree::scroll_indicator_thumbs`]) contenga el cursor con
//!   [`SCROLL_INDICATOR_HIT_SLOP`] px de margen SOLO en el eje transversal.
//!   Si hay, CONSUME el press (sin foco/click/drag/blur), captura el eje y
//!   traduce el delta a offset con la geometría de N1 vía
//!   [`WidgetTree::scroll_to`] (eventos `Scroll` normales), sin hover ni otros
//!   efectos. Release, CursorLeft, pérdida de foco de ventana, nodo
//!   muerto/desconectado o un press nuevo terminan el arrastre. En TÁCTIL no
//!   cambia nada: el pan ya desplaza y el thumb nativo es solo INDICADOR.
//! * **Touch (Fase 5, Android)** — `WindowEvent::Touch` entra por la MISMA
//!   máquina (cfg-agnostic: en desktop macOS nunca llega). `Started` =
//!   press (hover enter + `pressed` + `click_target`, y ACTUALIZA el cursor
//!   interno que usa el hit-test; NO toca el foco); `Moved` con scrolleable
//!   en la cadena del widget presionado = **pan** (delta 2D enrutado POR EJE
//!   con [`nearest_scrollable_for_axis`]: la diagonal va a contenedores
//!   distintos y un eje sin overflow se descarta; mismo signo). A diferencia
//!   de la rueda, el pan NO encadena: conserva el latch por gesto y no
//!   traspasa el remanente a un ancestro a mitad del gesto;
//!   `Ended` = click SOLO si el gesto no superó [`TOUCH_TAP_MAX_DISTANCE`] ni
//!   hizo pan (el click va al objetivo RESUELTO del press, igual que el
//!   ratón). En ese tap CONFIRMADO el FOCO se resuelve desde el objetivo
//!   CRUDO del press ([`focus_ancestor_or_self`]) y se aplica ANTES del
//!   click, para que los editores puedan re-pedir el IME. Si el PROPIO
//!   control tocado es el destino del click y es scrolleable (p. ej. el
//!   viewport de un `TextArea`), se ancla su offset para que el autoscroll
//!   de su `on_focus` (al caret viejo) no mueva el contenido bajo el dedo
//!   antes de traducir la coordenada del tap; un `on_focus` intencional que
//!   desplace un scroller ANCESTRO no se revierte. Además, si el
//!   objetivo CRUDO del press era de **fondo** (sin ancestro enfocable,
//!   clicable ni arrastrable), limpia el foco con
//!   [`WidgetTree::set_focus`]`(None)` — dispara los `blur` existentes (p. ej.
//!   apagar el IME) y NUNCA ocurre en un pan; `Cancelled` limpia sin click y
//!   conserva el foco previo. v1 single-touch: los toques con id ajeno al
//!   gesto activo se ignoran; si el primer dedo tenía una captura S0
//!   (long press/drag táctil), el segundo dedo la cancela POR COMPLETO y el
//!   primer dedo deja de poder panearear/clickear. Ver
//!   [`InputState::handle_touch`]. Un `Ended` de pan con muestras recientes
//!   arranca el fling v1 (ver el bullet de fling); un `Cancelled` o una
//!   captura S0 lo suprimen.
//! * **Gestos táctiles opt-in (S0)** — `on_long_press` (deadline de 500 ms
//!   con reloj inyectado) y `on_touch_drag` (ranura separada de `on_drag`):
//!   capturan el toque SOLO si el target o un ancestro instala el handler;
//!   suprimen pan/click/long press de su gesto y nunca cambian el foco.
//!   Ver [`InputState::poll_touch_long_press`] y
//!   [`InputState::next_touch_long_press_deadline`].
//! * **Doble tap opt-in (W1)** — `on_double_tap` (300 ms / 24 px, sin timer):
//!   dos taps CONFIRMADOS consecutivos que resuelven al mismo ancestro
//!   disparan el handler DESPUÉS del click normal del segundo tap. No suprime
//!   clicks ni cambia el foco/IME; no afecta al ratón. Ver
//!   [`crate::double_tap`].
//! * **Teclado (v1)** — el FOCO ya no vive en [`InputState`]: vive en el
//!   [`WidgetTree`] (click-to-focus al presionar sobre un widget enfocable) y
//!   se consulta con [`WidgetTree::focused`]. [`InputState`] guarda los
//!   modificadores vigentes ([`InputState::modifiers`]) y enruta cada
//!   `KeyboardInput` real al widget enfocado con
//!   [`crate::keyboard::route_key`]; los eventos sintéticos (repeticiones
//!   inyectadas por el backend) se ignoran. `Tab` / `Shift+Tab` navegan el
//!   foco cuando el widget enfocado no los consume (ver la doc de
//!   [`crate::keyboard::route_key`]). La edición de texto/IME
//!   (dead keys incluidas) sigue en backlog.
//!
//! # Interacción con los contadores del árbol (Fase 4)
//!
//! Los handlers (`set_on_click` / hover / tecla) se invocan FUERA de
//! cualquier traversal y reciben `&mut WidgetTree`: pueden mutar la UI
//! libremente y los contadores del árbol deciden el rebuild
//! ([`WidgetTree::needs_layout`] vs [`WidgetTree::needs_scene`]).
//! [`InputOutcome::repaint`] es `true` solo cuando algo que puede cambiar el
//! frame ocurrió (cambio de hover, click con handler, scroll efectivo, tecla
//! manejada por el widget enfocado): la app lo traduce a `dirty`, y con la
//! ventana quieta la CPU queda en 0%.
//!
//! El hit-testing ([`hit_test`]) recorre el árbol INVERSO al orden de
//! pintado (último subárbol pintado primero) y usa el layout FINAL
//! redondeado — el MISMO que pinta `build_scene` — así que el pixel probado y
//! el pixel pintado coinciden: los contenedores `Paint::None` SÍ son
//! objetivos (un panel transparente recibe eventos), los `Display::None` no,
//! y el punto del cursor se mapea restando los offsets de scroll de los
//! ancestros scrolleables respetando su clip (un punto fuera del viewport de
//! un scroll jamás pega a un hijo desbordado).
//!
//! Los tests de este módulo son 100% CPU: construyen [`WindowEvent`]s
//! sintéticos (`DeviceId::dummy()`) y verifican la máquina de estados
//! completa sin GPU ni ventana.

mod fling;
#[cfg(test)]
mod hidden_target_tests;
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub mod test_support;

use std::time::{Duration, Instant};

use winit::event::{ElementState, MouseButton, MouseScrollDelta, Touch, TouchPhase, WindowEvent};
use winit::window::CursorIcon;

use crate::double_tap::{DOUBLE_TAP_MAX_DELAY, DOUBLE_TAP_MAX_DISTANCE, DoubleTapInfo};
use crate::drag::{DragInfo, DragPhase, delta_between, exceeds_slop};
use crate::keyboard::KeyModifiers;
use crate::long_press::{LONG_PRESS_DELAY, LongPressInfo, LongPressPhase};
use crate::scene::{clip_contains_point, intersect_clips, rect_contains};
use crate::taffy::{Display, Position};
use crate::tree::{
    Affine2, FocusReason, Homography3, TransformStyle, WidgetId, WidgetTree, combine_transform,
    content_box_at, full_homography_3d,
};

/// Avance de scroll por muesca de rueda, en px LÓGICOS: un `LineDelta` de
/// 1.0 desplaza el contenido 48 px (velocidad estándar de UI, ~3 líneas de
/// 16 px). Los `PixelDelta` (touchpad) no lo usan: viajan en px reales.
pub const WHEEL_LINE_HEIGHT: f32 = 48.0;

/// Slop del tap táctil, en px LÓGICOS: el desplazamiento total del gesto
/// (distancia recta desde el punto de `Touch::Started` hasta el punto
/// actual) por debajo del cual el gesto sigue siendo un tap candidato.
///
/// Superarlo convierte el gesto en pan/drag: soltar NO dispara click,
/// aunque el dedo VUELVA al punto de partida — el desplazamiento
/// intermedio ya movió (o intentó mover) la lista, y la semántica táctil
/// estándar castiga el tap con el recorrido, no con la posición final.
/// 8 px ≈ el `touchSlop` típico de Android (`ViewConfiguration`).
///
/// DECISIÓN (por qué distancia-recta-desde-el-inicio y no longitud de
/// camino acumulada): el jitter de un dedo quieto suma px de camino sin
/// desplazarse — medir camino mataría taps legítimos; la distancia al
/// origen mide lo que el usuario percibe como "el dedo se movió". El flag
/// de pan ES pegajoso (`InputState::touch_panned`): basta con haber
/// superado el umbral UNA vez durante el gesto.
pub const TOUCH_TAP_MAX_DISTANCE: f32 = 8.0;

/// Margen (px LÓGICOS) que amplía el área de toque del thumb del indicador
/// NATIVO en el eje TRANSVERSAL a su desplazamiento (N2). El eje longitudinal
/// conserva el rect exacto del thumb para no robar presses del contenido a lo
/// largo de la pista.
pub const SCROLL_INDICATOR_HIT_SLOP: f32 = 12.0;

/// Ancho TRANSVERSAL mínimo (px LÓGICOS) de la zona de toque táctil del
/// indicador NATIVO (thumb y carril). A diferencia del ratón, un dedo necesita
/// un blanco de al menos 24 px: la zona se centra en la barra y, si asoma del
/// viewport del scroller, se DESPLAZA hacia dentro (nunca se recorta) para
/// conservar el ancho. El eje longitudinal mantiene el rect exacto.
const SCROLL_INDICATOR_TOUCH_MIN: f32 = 24.0;

/// Ventana temporal máxima entre dos presses de ratón consecutivos para
/// contarlos como multi-click (estilo `NSEvent.clickCount` de macOS).
/// 500 ms cubre el doble/triple click estándar del sistema.
pub const MOUSE_MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(500);

/// Distancia máxima (px LÓGICOS) entre dos presses consecutivos para que el
/// segundo cuente como continuación del multi-click. Mismo slop que el drag
/// (4 px): un temblor mínimo del ratón no rompe la secuencia.
pub const MOUSE_MULTI_CLICK_SLOP_PX: f32 = 4.0;

/// Efectos colaterales de procesar un evento de ventana.
///
/// [`InputState::handle_window_event`] nunca pinta ni toca la ventana: reporta
/// QUÉ hay que hacer y la app (dueña del event loop) lo ejecuta.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputOutcome {
    /// Ocurrió algo que puede cambiar el frame (cambio de hover, click con
    /// handler, scroll efectivo, limpieza de hover, tecla manejada por el
    /// widget enfocado): la app debe marcar su dirty flag y
    /// `request_redraw`. `false` = no hay nada nuevo que pintar
    /// (p. ej. `CursorMoved` dentro del MISMO widget).
    pub repaint: bool,
    /// El icono de cursor deseado cambió ([`InputState::cursor_icon`] tiene
    /// el nuevo): la app debe llamar `window.set_cursor(...)` UNA vez. Con
    /// `false` NO hay que tocar el cursor (evita syscalls por movimiento).
    pub cursor_changed: bool,
}

impl InputOutcome {
    /// El mismo resultado, que además repinta si `repaint`.
    fn or_repaint(mut self, repaint: bool) -> Self {
        self.repaint |= repaint;
        self
    }

    /// Ningún efecto: no repintar y no tocar el cursor (igual que
    /// [`InputOutcome::default`], con nombre explícito para leer mejor).
    pub const NOTHING: Self = Self {
        repaint: false,
        cursor_changed: false,
    };
}

/// Hit-testing sobre el árbol: el widget MÁS AL TOPE cuyo layout contiene
/// `cursor_logical`, o `None` si el punto no cae en ningún widget.
///
/// * `viewport_logical` es el tamaño lógico de la ventana (`[ancho, alto]`);
///   un punto fuera de ella devuelve `None` inmediatamente (la raíz SIEMPRE
///   la llena, así que equivale a "fuera de todo widget").
/// * El recorrido es INVERSO al orden de pintado de `build_scene` (DFS con
///   los hijos visitados AL REVÉS en su orden de PINTADO: z estable ascendente
///   entre hermanos, empates por orden lógico): gana el widget topmost,
///   exactamente el que el usuario ve en ese pixel.
/// * Usa el layout FINAL redondeado — el mismo que pinta el renderer — así
///   que el pixel probado es el pixel pintado.
/// * EXCLUYE los subárboles `Display::None`; los contenedores `Paint::None`
///   SÍ son objetivos (la interactividad la define tener handler o ser
///   scrolleable, no el paint).
/// * **Scroll**: al descender a un contenedor scrolleable el punto vive en el
///   espacio trasladado (los hijos pintan en `absolute − offset`) y el clip
///   se intersecta con su content box: un punto fuera del viewport del scroll
///   NO pega a hijos desbordados, igual que en el pintado.
/// * **Escape de clip opt-in**: un widget marcado con
///   `WidgetTree::set_scroll_clip_escape` comprueba su caja contra el clip
///   de ENTRADA de su scroller ancestro más cercano (el que ese scroller
///   recibió de sus ancestros), así que puede ser hitable justo fuera del
///   content box inmediato, mientras ese viewport no sea vacío. Sigue
///   limitado por los scrollers externos (y, sin ellos, por el
///   framebuffer/ventana), exactamente como su paint en `build_scene`. Con el
///   clip NORMAL vacío se poda sin descender, igual que el paint.
/// * Widgets sin layout computado aún no son objetivos (`None`).
#[must_use]
pub fn hit_test(
    tree: &WidgetTree,
    viewport_logical: [f32; 2],
    cursor_logical: [f32; 2],
) -> Option<WidgetId> {
    if !rect_contains(
        [0.0, 0.0, viewport_logical[0], viewport_logical[1]],
        cursor_logical,
    ) {
        return None;
    }
    let hit = hit_test_widget(
        tree,
        tree.root()?,
        cursor_logical,
        HitFrame {
            scene_cursor: cursor_logical,
            origin: [0.0, 0.0],
            clip: None,
            pre_scroll_clip: None,
            transform: None,
            p3d_root: None,
            skip_transform: false,
        },
    )?;
    // View Transition activa: el estado viejo/nuevo se está componiendo y
    // ningún nodo DENTRO de su raíz recibe eventos hasta que termine.
    if tree.view_transition_blocks_hit(hit) {
        None
    } else {
        Some(hit)
    }
}

/// Estado de escena que acompaña al cursor LOCAL durante el descenso.
///
/// El `cursor` que recibe [`hit_test_widget`] vive en el espacio de layout del
/// padre y se transforma con la inversa de cada nodo para comparar cajas. El
/// `scene_cursor` es el punto ORIGINAL de la ventana (nunca transformado) y se
/// usa para los clips, que `build_scene` emite en coordenadas de escena. La
/// afín `transform` acumulada (padre ∘ hijo) reproduce exactamente los clips
/// transformados que emite la escena. `origin`/`clip`/`pre_scroll_clip`
/// conservan la semántica histórica (origen absoluto del padre, clip heredado
/// y clip de entrada del scroller más cercano).
#[derive(Clone, Copy)]
struct HitFrame {
    scene_cursor: [f32; 2],
    origin: [f32; 2],
    clip: Option<[f32; 4]>,
    pre_scroll_clip: Option<[f32; 4]>,
    transform: Option<Affine2>,
    /// Contexto preserve-3d activo durante el descenso histórico.
    p3d_root: Option<WidgetId>,
    /// La homografía acumulada ya llevó el cursor al plano de este nodo.
    skip_transform: bool,
}

/// Paso recursivo del hit-testing: `cursor` está en el espacio de layout del
/// padre; `frame` lleva el punto de escena, el origen absoluto, los clips y la
/// afín acumulada. Un `clip` normal vacío poda el subárbol sin descender
/// (misma regla que `build_scene`).
fn hit_test_widget(
    tree: &WidgetTree,
    id: WidgetId,
    cursor: [f32; 2],
    frame: HitFrame,
) -> Option<WidgetId> {
    let data = tree.widget_data(id);
    if data.style().display == Display::None {
        return None;
    }
    let HitFrame {
        scene_cursor,
        origin,
        clip,
        pre_scroll_clip,
        transform,
        p3d_root,
        skip_transform,
    } = frame;
    // `Position::Fixed` se ancla a la RAÍZ: descarta el origen, el scroll y la
    // afín acumulados por los ancestros intermedios, y hereda SOLO el clip de
    // la raíz (`None`; el viewport final lo limita `hit_test`). El cursor de
    // escena original ya está en coordenadas de la raíz, así que se usa tal
    // cual (no el local invertido por los ancestros). Misma geometría que
    // `build_scene`.
    let (origin, clip, pre_scroll_clip, transform, cursor) =
        if data.style().position == Position::Fixed {
            (tree.root_origin(), None, None, None, scene_cursor)
        } else {
            (origin, clip, pre_scroll_clip, transform, cursor)
        };
    // Misma poda que `build_scene`: un clip NORMAL vacío deja fuera al
    // subárbol completo (también a los descendientes marcados con escape), así
    // que no se desciende ni se devuelve un handle que el paint no emite.
    let clip_is_empty = match clip {
        Some([_, _, width, height]) => width <= 0.0 || height <= 0.0,
        None => false,
    };
    if clip_is_empty {
        return None;
    }
    let layout = data.layout()?;
    let absolute = [origin[0] + layout.location.x, origin[1] + layout.location.y];
    // Transform 2D/3D: afín local del nodo y acumulada (padre ∘ hijo). El
    // cursor se lleva al espacio de layout con la INVERSA local antes de
    // comparar cajas y descender; una escala 0 (afín no invertible) elimina al
    // nodo y su subárbol. `None` = identidad. En una capa 3D la inversa es la
    // homografía (con división por w) y los hijos viven en el plano local del
    // nodo (sin arrastrar la afín acumulada, igual que la emisión).
    let local = data.local_transform(origin, absolute, [layout.size.width, layout.size.height]);
    let node_transform = combine_transform(transform, local);
    let (cursor, node_transform) = if skip_transform {
        (cursor, None)
    } else if let Some(homography) = tree.local_homography_3d(
        id,
        origin,
        absolute,
        [layout.size.width, layout.size.height],
    ) {
        // Mismo criterio que `emit_widget`: la afín heredada del paint es
        // la del espacio de EMISIÓN, donde las capas 2D hornean solo
        // escalas positivas (determinante >= 0). Por eso el signo lo fija
        // la homografía LOCAL; usar aquí `transform` (afín de escena, que
        // incluye espejos) rompería la paridad con el paint.
        if data.backface_hidden() && full_homography_3d(None, homography).determinant() < 0.0 {
            return None;
        }
        let local_cursor = homography.inverse()?.apply(cursor)?;
        (local_cursor, None)
    } else {
        let cursor = match local {
            Some(local) => local.inverse()?.apply(cursor),
            None => cursor,
        };
        (cursor, node_transform)
    };

    // Geometría de los hijos: bajo un contenedor scrolleable el punto vive
    // en el espacio trasladado y el clip acumulado se intersecta con el
    // content box del contenedor — la MISMA geometría que emite
    // `build_scene`: lo pintado y lo clicable coinciden exactamente. El
    // content box se transforma con la afín ACUMULADA, igual que en la
    // emisión, porque el clip heredado está en coordenadas de escena.
    // El escape de clip es del widget PROPIO: los hijos no marcados heredan
    // el clip NORMAL, y el `pre_scroll_clip` de un hijo es el clip de entrada
    // de su scroller más cercano (este nodo si es scrolleable).
    let (child_origin, child_clip, descend) = if data.scrollable() {
        let offset = data.scroll_offset();
        let viewport_box = content_box_at(absolute, layout);
        let scene_box = match node_transform {
            Some(transform) => transform.apply_rect(viewport_box),
            None => viewport_box,
        };
        // El clip axis-aligned es solo el AABB del viewport. Con una
        // rotación (o espejo) el AABB incluye puntos que el viewport REAL no
        // cubre; antes de descender se exige estar dentro del rect local. Con
        // una afín axis-aligned positiva AABB == viewport y no hace falta.
        let descend = match node_transform {
            Some(transform) if !transform.is_axis_aligned_positive() => {
                rect_contains(viewport_box, cursor)
            }
            _ => true,
        };
        (
            [absolute[0] - offset[0], absolute[1] - offset[1]],
            intersect_clips(clip, Some(scene_box)),
            descend,
        )
    } else {
        (absolute, clip, true)
    };
    let child_pre_scroll_clip = if data.scrollable() {
        clip
    } else {
        pre_scroll_clip
    };

    // `clip-path` CSS: un punto fuera de la forma no acierta en el nodo NI en
    // sus descendientes. El cursor ya está en el espacio LOCAL de layout del
    // nodo (se invirtió su afín), así que se compara contra la misma geometría
    // que usa el compositor, relativa a la esquina de la caja de borde.
    if let Some(clip_path) = data.clip_path() {
        let local = [cursor[0] - absolute[0], cursor[1] - absolute[1]];
        if !clip_path.contains(local, [layout.size.width, layout.size.height]) {
            return None;
        }
    }

    // INVERSO al orden de pintado: el último subárbol pintado (topmost)
    // decide primero. Un hijo puede desbordar al padre (sin clip los hijos
    // pintan fuera), así que se recorre el subárbol aunque la caja del padre
    // no contenga el punto; el clip heredado es el único recorte. Un scroller
    // rotado, en cambio, no desciende si el punto cae fuera de su viewport
    // real: el AABB del clip es más laxo que el rombo.
    let starts_p3d_context = tree.transform_style(id) == Some(TransformStyle::Preserve3d)
        && tree.p3d_context_allowed(id);
    let is_context_root = p3d_root.is_none() && starts_p3d_context;
    if descend {
        if is_context_root {
            let mut winner: Option<(usize, f32, WidgetId, [f32; 2], crate::tree::P3dHitPlane)> =
                None;
            for (order, plane) in tree.p3d_hit_planes(id).into_iter().enumerate() {
                if !clip_contains_point(plane.clip, scene_cursor) {
                    continue;
                }
                let homography = Homography3::from_array(plane.homography);
                let Some(local_cursor) = homography
                    .inverse()
                    .and_then(|inverse| inverse.apply(scene_cursor))
                else {
                    continue;
                };
                if homography.w_at(local_cursor) <= 0.0
                    || !rect_contains(plane.bounds, local_cursor)
                {
                    continue;
                }
                let replace = winner.as_ref().is_none_or(|(previous_order, depth, ..)| {
                    plane.depth.total_cmp(depth).is_gt()
                        || (plane.depth.total_cmp(depth).is_eq() && order > *previous_order)
                });
                if replace {
                    winner = Some((order, plane.depth, plane.id, local_cursor, plane));
                }
            }
            if let Some((_, _, plane_id, local_cursor, plane)) = winner {
                let plane_frame = HitFrame {
                    scene_cursor,
                    origin: plane.origin,
                    clip: plane.clip,
                    pre_scroll_clip: plane.pre_scroll_clip,
                    transform: None,
                    p3d_root: Some(id),
                    skip_transform: true,
                };
                if let Some(hit) = hit_test_widget(tree, plane_id, local_cursor, plane_frame) {
                    return Some(hit);
                }
            }
        }
        for &child in tree.paint_children(id).iter().rev() {
            let child_frame = HitFrame {
                scene_cursor,
                origin: child_origin,
                clip: child_clip,
                pre_scroll_clip: child_pre_scroll_clip,
                transform: node_transform,
                p3d_root: if tree.p3d_context_allowed(id) {
                    p3d_root.or_else(|| starts_p3d_context.then_some(id))
                } else {
                    None
                },
                skip_transform: false,
            };
            if let Some(hit) = hit_test_widget(tree, child, cursor, child_frame) {
                return Some(hit);
            }
        }
    }

    // El propio widget: candidato si el punto LOCAL cae en su caja pintada Y
    // el punto de ESCENA pasa el clip de sus ancestros scrolleables. Un widget
    // marcado usa el clip de ENTRADA de su scroller más cercano (escape del
    // content box inmediato, nunca de los clips externos).
    let hit_clip = if data.scroll_clip_escape() {
        pre_scroll_clip
    } else {
        clip
    };
    let bounds = [
        absolute[0],
        absolute[1],
        layout.size.width,
        layout.size.height,
    ];
    if rect_contains(bounds, cursor) && clip_contains_point(hit_clip, scene_cursor) {
        return Some(id);
    }
    None
}

/// Primer widget ENFOCABLE de la cadena `from` → raíz (`from` incluido): el
/// destinatario del CLICK-TO-FOCUS.
///
/// * `Some(id)` — el propio hit crudo si es enfocable, o su ancestro
///   enfocable más cercano (comportamiento estándar: pulsar el label de un
///   campo enfoca el campo).
/// * `None` — ni el widget ni sus ancestros aceptan foco: el press NO toca
///   el foco actual (diseño deliberado: un div no enfocable no roba el foco
///   de un input, ni lo limpia). Solo un press SIN objetivo
///   (`hit_test == None`) limpia el foco.
///
/// La elegibilidad (`FocusPolicy::pointer`; los nodos nuevos usan
/// [`FocusPolicy::NONE`](crate::tree::FocusPolicy::NONE)) afecta SOLO al
/// auto-foco: el hit-test, el dispatch de click/hover y el cursor no cambian
/// (un widget sin foco por puntero sigue siendo interactivo).
fn focus_ancestor_or_self(tree: &WidgetTree, from: WidgetId) -> Option<WidgetId> {
    let mut current = Some(from);
    while let Some(id) = current {
        if tree.widget_data(id).focus_policy().pointer {
            return Some(id);
        }
        current = tree.parent(id);
    }
    None
}

/// Localiza el PRIMER contenedor scrolleable en la cadena `from` → raíz
/// (`from` incluido), SIN mirar overflow. `None` = ni el propio widget ni
/// ningún ancestro es scrolleable.
///
/// La usa el CURSOR VISUAL (hay scrolleable en la cadena → `Pointer`). El PAN
/// táctil ya NO la usa: enruta por eje con
/// [`nearest_scrollable_for_axis`] (misma cadena, filtrada por overflow), y
/// la rueda también.
fn nearest_scrollable(tree: &WidgetTree, from: WidgetId) -> Option<WidgetId> {
    let mut current = Some(from);
    loop {
        match current {
            Some(id) if tree.scrollable(id) => return Some(id),
            Some(id) => current = tree.parent(id),
            None => return None,
        }
    }
}

/// ¿El cursor cae dentro del thumb `rect` (`[x, y, w, h]`) ampliado
/// [`SCROLL_INDICATOR_HIT_SLOP`] SOLO en su eje transversal?
///
/// Eje `0` (thumb horizontal): se amplía Y; eje `1` (vertical): se amplía X.
/// El eje de desplazamiento exige el rect exacto. Valores no finitos ⇒ no.
fn indicator_thumb_hit(rect: [f32; 4], axis: usize, cursor: [f32; 2]) -> bool {
    let [x, y, w, h] = rect;
    if ![x, y, w, h, cursor[0], cursor[1]]
        .iter()
        .all(|value| value.is_finite())
    {
        return false;
    }
    let slop = SCROLL_INDICATOR_HIT_SLOP;
    let (min_x, max_x, min_y, max_y) = if axis == 0 {
        (x, x + w, y - slop, y + h + slop)
    } else {
        (x - slop, x + w + slop, y, y + h)
    };
    cursor[0] >= min_x && cursor[0] <= max_x && cursor[1] >= min_y && cursor[1] <= max_y
}

/// Lleva un punto de ESCENA al espacio de layout local de `id` con la inversa
/// de su afín acumulada. `None` si la transformación no es invertible.
///
/// Los rects de [`WidgetTree::scroll_indicator_thumbs`] viven en coordenadas
/// absolutas de layout (sin transform): comparar el cursor de escena con ellos
/// solo es correcto cuando el nodo no está rotado/escalado/trasladado.
fn local_point(tree: &WidgetTree, id: WidgetId, point: [f32; 2]) -> Option<[f32; 2]> {
    local_point_with(tree.scene_transform(id), point)
}

/// Igual que [`local_point`] pero con la afín ya calculada por
/// [`WidgetTree::scene_transform_chain`] (evita re-recorrer la cadena por
/// ancestro).
fn local_point_with(transform: Option<Affine2>, point: [f32; 2]) -> Option<[f32; 2]> {
    match transform {
        None => Some(point),
        Some(transform) => transform.inverse().map(|inverse| inverse.apply(point)),
    }
}

/// Busca, desde `from` hacia la raíz, el scroller MÁS INTERNO con un thumb
/// visible bajo `cursor` (con el margen transversal N2). Devuelve
/// `(scroller, eje)`.
fn indicator_drag_target(
    tree: &WidgetTree,
    from: WidgetId,
    cursor: [f32; 2],
) -> Option<(WidgetId, usize)> {
    for (id, transform) in tree.scene_transform_chain(from).into_iter().rev() {
        let Some(local) = local_point_with(transform, cursor) else {
            continue;
        };
        let thumbs = tree.scroll_indicator_thumbs(id);
        for (axis, thumb) in thumbs.iter().enumerate() {
            if let Some(rect) = thumb
                && indicator_thumb_hit(*rect, axis, local)
            {
                return Some((id, axis));
            }
        }
    }
    None
}

/// Rect ABSOLUTO del CARRIL del indicador NATIVO para `axis`, derivado del
/// thumb visible con la MISMA geometría de N1: la pista empieza donde el thumb
/// estaría con offset 0 (`thumb_pos − offset/max · travel`). Solo existe si el
/// thumb existe (R3: la visibilidad del indicador no cambia).
fn indicator_track_rect(
    tree: &WidgetTree,
    scroller: WidgetId,
    axis: usize,
    thumb: [f32; 4],
) -> Option<[f32; 4]> {
    let track_len = tree.scroll_indicator_track_len(scroller, axis)?;
    let max_offset = tree.scroll_max(scroller)[axis];
    let offset = tree.scroll_offset(scroller)[axis];
    let thumb_len = if axis == 0 { thumb[2] } else { thumb[3] };
    let travel = track_len - thumb_len;
    if !travel.is_finite() || !max_offset.is_finite() || !offset.is_finite() {
        return None;
    }
    let pos = if max_offset > 0.0 && travel > 0.0 {
        (offset / max_offset * travel).clamp(0.0, travel)
    } else {
        0.0
    };
    let rect = if axis == 0 {
        [thumb[0] - pos, thumb[1], track_len, thumb[3]]
    } else {
        [thumb[0], thumb[1] - pos, thumb[2], track_len]
    };
    rect.iter().all(|value| value.is_finite()).then_some(rect)
}

/// Rect ABSOLUTO del viewport (border box) de un scroller, para recortar la
/// zona táctil ampliada sin salirse de él.
fn scroller_viewport(tree: &WidgetTree, scroller: WidgetId) -> Option<[f32; 4]> {
    let layout = tree.layout(scroller)?;
    let origin = tree.absolute_origin(scroller);
    let rect = [origin[0], origin[1], layout.size.width, layout.size.height];
    rect.iter().all(|value| value.is_finite()).then_some(rect)
}

/// ¿El punto cae en la zona de TOQUE táctil de `rect` (`[x, y, w, h]`)?
///
/// El eje longitudinal exige el rect exacto. El transversal usa un ancho
/// mínimo de [`SCROLL_INDICATOR_TOUCH_MIN`] centrado en la barra; si la zona
/// asoma del `viewport` del scroller se DESPLAZA (no se recorta) para
/// conservar el ancho siempre que el viewport lo permita.
fn indicator_touch_hit(rect: [f32; 4], axis: usize, cursor: [f32; 2], viewport: [f32; 4]) -> bool {
    let [x, y, w, h] = rect;
    if ![
        x,
        y,
        w,
        h,
        cursor[0],
        cursor[1],
        viewport[0],
        viewport[1],
        viewport[2],
        viewport[3],
    ]
    .iter()
    .all(|value| value.is_finite())
    {
        return false;
    }
    let along = if axis == 0 {
        cursor[0] >= x && cursor[0] <= x + w
    } else {
        cursor[1] >= y && cursor[1] <= y + h
    };
    if !along {
        return false;
    }
    let (bar_min, bar_max) = if axis == 0 { (y, y + h) } else { (x, x + w) };
    let (view_min, view_max) = if axis == 0 {
        (viewport[1], viewport[1] + viewport[3])
    } else {
        (viewport[0], viewport[0] + viewport[2])
    };
    let width = SCROLL_INDICATOR_TOUCH_MIN.max(bar_max - bar_min);
    let center = (bar_min + bar_max) * 0.5;
    let mut min = center - width * 0.5;
    let mut max = center + width * 0.5;
    if min < view_min {
        max += view_min - min;
        min = view_min;
    }
    if max > view_max {
        min -= max - view_max;
        max = view_max;
    }
    min = min.max(view_min);
    max = max.min(view_max);
    let transverse = if axis == 0 { 1 } else { 0 };
    cursor[transverse] >= min && cursor[transverse] <= max
}

/// Busca desde `from` hacia la raíz el scroller MÁS INTERNO cuyo CARRIL cae
/// bajo `cursor` (margen transversal [`SCROLL_INDICATOR_HIT_SLOP`], el mismo
/// del thumb). El thumb se consulta ANTES que el carril en el press.
fn indicator_track_target(
    tree: &WidgetTree,
    from: WidgetId,
    cursor: [f32; 2],
) -> Option<(WidgetId, usize)> {
    for (id, transform) in tree.scene_transform_chain(from).into_iter().rev() {
        let Some(local) = local_point_with(transform, cursor) else {
            continue;
        };
        let thumbs = tree.scroll_indicator_thumbs(id);
        for (axis, thumb) in thumbs.iter().enumerate() {
            if let Some(thumb) = thumb
                && let Some(track) = indicator_track_rect(tree, id, axis, *thumb)
                && indicator_thumb_hit(track, axis, local)
            {
                return Some((id, axis));
            }
        }
    }
    None
}

/// Resuelve el objetivo TÁCTIL del indicador desde el hit crudo: thumb primero
/// (zona ampliada) y después carril, ambos con la zona transversal de 24 px
/// recortada al viewport. Devuelve `(scroller, eje, es_thumb)`.
fn indicator_touch_target(
    tree: &WidgetTree,
    window_viewport: [f32; 2],
    cursor: [f32; 2],
) -> Option<(WidgetId, usize, bool)> {
    let from = hit_test(tree, window_viewport, cursor)?;
    for (id, transform) in tree.scene_transform_chain(from).into_iter().rev() {
        let Some(local) = local_point_with(transform, cursor) else {
            continue;
        };
        let Some(viewport) = scroller_viewport(tree, id) else {
            continue;
        };
        let thumbs = tree.scroll_indicator_thumbs(id);
        for (axis, thumb) in thumbs.iter().enumerate() {
            if let Some(rect) = thumb
                && indicator_touch_hit(*rect, axis, local, viewport)
            {
                return Some((id, axis, true));
            }
        }
        for (axis, thumb) in thumbs.iter().enumerate() {
            if let Some(thumb) = thumb
                && let Some(track) = indicator_track_rect(tree, id, axis, *thumb)
                && indicator_touch_hit(track, axis, local, viewport)
            {
                return Some((id, axis, false));
            }
        }
    }
    None
}

/// Salto del thumb al pulsar el CARRIL: coloca su CENTRO en `point` y deja el
/// offset `clamp((p − track_start − thumb_len/2)/travel · max, 0, max)`.
/// Devuelve `false` si la geometría ya no es válida (el press cae al flujo
/// normal).
fn jump_indicator_thumb(
    tree: &mut WidgetTree,
    scroller: WidgetId,
    axis: usize,
    point: [f32; 2],
) -> bool {
    let Some(point) = local_point(tree, scroller, point) else {
        return false;
    };
    let Some(thumb) = tree.scroll_indicator_thumbs(scroller)[axis] else {
        return false;
    };
    let Some(track) = indicator_track_rect(tree, scroller, axis, thumb) else {
        return false;
    };
    let track_len = if axis == 0 { track[2] } else { track[3] };
    let thumb_len = if axis == 0 { thumb[2] } else { thumb[3] };
    let travel = track_len - thumb_len;
    let max_offset = tree.scroll_max(scroller)[axis];
    if !travel.is_finite() || travel <= 0.0 || !max_offset.is_finite() || max_offset <= 0.0 {
        return false;
    }
    let track_start = if axis == 0 { track[0] } else { track[1] };
    let offset = ((point[axis] - track_start - thumb_len * 0.5) / travel * max_offset)
        .clamp(0.0, max_offset);
    if !offset.is_finite() {
        return false;
    }
    let current = tree.scroll_offset(scroller);
    let (x, y) = if axis == 0 {
        (offset, current[1])
    } else {
        (current[0], offset)
    };
    tree.cancel_smooth_scroll(scroller);
    let _ = tree.scroll_to_immediate(scroller, x, y);
    true
}

/// Umbral de overflow REAL por eje para el routing axis-aware de rueda y
/// pan táctil: un `scroll_max` por debajo se considera "sin recorrido"
/// (ruido de la aritmética f32 del layout; menos de 1/64 px no es
/// scrolleable a efectos prácticos y absorber un eje completo por 0.001 px
/// sería un robo).
const WHEEL_AXIS_OVERFLOW_EPSILON: f32 = 1.0 / 64.0;

/// Cota de seguridad del recorrido de padres para comprobar que un contenedor
/// de fling cuelga de la raíz ACTIVA (keep-alive detached queda fuera).
///
/// Un árbol sano nunca se acerca a esta cota; el límite evita un bucle si una
/// mutación externa dejara una cadena de padres corrupta.
const FLING_MAX_ANCESTOR_STEPS: usize = 256;

/// ¿`id` está vivo y es alcanzable desde la raíz actual siguiendo `parent`?
///
/// Los subárboles keep-alive de [`WidgetTree::set_children`] conservan sus ids
/// y sus `children` internos, pero su raíz descolgada tiene `parent == None`.
/// Un descendiente de ese subárbol NO es alcanzable aunque su `parent` sea
/// `Some`: este recorrido sube toda la cadena hasta la raíz real. Sin raíz
/// (`root() == None`) nada es alcanzable.
///
/// No muta el árbol y solo se usa ANTES de escribir un offset.
fn reachable_from_root(tree: &WidgetTree, id: WidgetId) -> bool {
    if !tree.contains(id) {
        return false;
    }
    let Some(root) = tree.root().filter(|root| tree.contains(*root)) else {
        return false;
    };
    let mut current = Some(id);
    let mut steps = 0usize;
    while let Some(node) = current {
        if node == root {
            return true;
        }
        if steps >= FLING_MAX_ANCESTOR_STEPS {
            return false;
        }
        steps += 1;
        current = tree.parent(node);
    }
    false
}

/// ¿El contenedor puede integrar el eje `axis` en este tick? Se evalúa
/// SIEMPRE antes de cualquier setter, para que tras un `on_scroll` no haga
/// falta releer `scrollable`/`scroll_max` del id afectado.
fn fling_axis_tickable(tree: &WidgetTree, container: WidgetId, axis: usize) -> bool {
    reachable_from_root(tree, container)
        && tree.scrollable(container)
        && tree.scroll_max(container)[axis] > WHEEL_AXIS_OVERFLOW_EPSILON
}

/// Resuelve el ORIGEN del routing de scroll (1E D6): si el hit o un ancestro
/// suyo es un PROXY de una barra (`track`/`thumb`), devuelve el scroller
/// gobernado; si no, el propio hit. Así la rueda/pan sobre una barra mueven su
/// target y no un ancestro ajeno del `parent`.
fn scroll_proxy_origin(tree: &WidgetTree, from: WidgetId) -> WidgetId {
    let mut current = Some(from);
    while let Some(id) = current {
        if let Some(target) = tree.scroll_proxy(id) {
            return target;
        }
        current = tree.parent(id);
        if current.is_none() {
            break;
        }
    }
    from
}

/// Primer scrollable en la cadena hit→raíz (`from` incluido) con overflow
/// REAL (> ~0, ver [`WHEEL_AXIS_OVERFLOW_EPSILON`]) en el eje `axis`
/// (0 = X, 1 = Y): consulta `tree.scroll_max(id)[axis]`. `None` = ningún
/// contenedor de la cadena puede consumir ese eje (pan y fling lo descartan).
///
/// Variante AXIS-AWARE usada por el PAN táctil y el fling: misma caminata por
/// la cadena de padres, pero un scrollable SIN recorrido en el eje pedido no
/// corta la búsqueda — se lo salta y sigue subiendo (el timeline horizontal
/// deja pasar el pan vertical a la app; antes el primer scrolleable se comía
/// el eje clampeándolo a 0 y se perdía). NO hace chaining: devuelve un ÚNICO
/// contenedor, que es el latch por gesto del pan táctil. La rueda ya no usa
/// este helper: su contrato 1E D5 recorre y encadena el remanente por eje
/// (ver `handle_wheel`). Si el hit o un ancestro es proxy de una barra, la
/// búsqueda empieza en su target ([`scroll_proxy_origin`]).
fn nearest_scrollable_for_axis(tree: &WidgetTree, from: WidgetId, axis: usize) -> Option<WidgetId> {
    let mut current = Some(scroll_proxy_origin(tree, from));
    loop {
        match current {
            Some(id)
                if tree.scrollable(id)
                    && tree.scroll_max(id)[axis] > WHEEL_AXIS_OVERFLOW_EPSILON =>
            {
                return Some(id);
            }
            Some(id) => current = tree.parent(id),
            None => return None,
        }
    }
}

/// Encadena la rueda en UN eje (1E D5): camina desde `from` hacia la raíz y
/// aplica el delta al primer scroller con capacidad EN LA DIRECCIÓN pedida;
/// lo que el clamp no pudo absorber (remanente) pasa al siguiente ancestro
/// elegible, saltando los que están en su límite o no desbordan ese eje.
///
/// `delta` usa el signo del OFFSET (positivo = aumenta), ya convertido desde
/// el delta de la rueda. Devuelve si hubo algún cambio efectivo para el
/// repaint. El remanente se calcula SIEMPRE desde el pedido original (en
/// `f64`), no restando `applied` en `f32` nivel a nivel: así 3+ niveles no
/// acumulan error de redondeo. Cada candidato consume solo lo que le queda y
/// el mismo delta nunca se aplica dos veces.
///
/// El padre se captura ANTES de aplicar, porque el `on_scroll` del propio
/// scroller puede destruirlo o REPARENTARLO: si reparenta, la cadena sigue la
/// RUTA CAPTURADA al inicio (los ids se revalidan; un ancestro muerto corta).
/// Si el hit o un ancestro es proxy de una barra, se arranca en su target
/// ([`scroll_proxy_origin`]).
fn wheel_scroll_chain_axis(tree: &mut WidgetTree, from: WidgetId, axis: usize, delta: f32) -> bool {
    if !delta.is_finite() || delta == 0.0 {
        return false;
    }
    let requested = f64::from(delta);
    let mut consumed = 0.0_f64;
    let mut repaint = false;
    let mut current = Some(scroll_proxy_origin(tree, from));
    while let Some(id) = current {
        if !tree.contains(id) {
            break;
        }
        let parent = tree.parent(id);
        let remaining = requested - consumed;
        if remaining == 0.0 {
            break;
        }
        if tree.scrollable(id) {
            let max = tree.scroll_max(id)[axis];
            if max > WHEEL_AXIS_OVERFLOW_EPSILON {
                let offset = tree.scroll_offset(id)[axis];
                // Capacidad en la DIRECCIÓN del delta: un scroller ya en el
                // tope (de ese lado) no bloquea; su remanente sube.
                let has_room = if remaining > 0.0 {
                    offset < max
                } else {
                    offset > 0.0
                };
                // La rueda toma el control del scroller solo si HAY recorrido
                // en su dirección. Sin recorrido el evento puede ser residual
                // (momentum del SO) y no debe cancelar un snap suave en vuelo;
                // un smooth programático sí se cancela (comportamiento previo).
                if has_room || !tree.scroll_snap_in_flight(id) {
                    tree.cancel_smooth_scroll(id);
                }
                if has_room {
                    let step = remaining as f32;
                    let result = if axis == 0 {
                        tree.scroll_by_immediate(id, step, 0.0)
                    } else {
                        tree.scroll_by_immediate(id, 0.0, step)
                    };
                    let applied = result.applied[axis];
                    if applied != 0.0 {
                        repaint = true;
                        consumed += f64::from(applied);
                        // Fin de rueda (debounce compartido): el snap se
                        // decide ~120 ms después del ÚLTIMO evento.
                        tree.schedule_scroll_snap(id);
                    }
                }
            }
        }
        current = parent;
    }
    repaint
}

/// ¿El objetivo CRUDO `id` cae en el **fondo** de la UI a efectos del blur de
/// fondo (press de ratón y tap táctil)? `true` cuando NI él NI sus ancestros
/// ofrecen una interacción que pueda reclamar/retener el foco:
///
/// * ningún ancestro **enfocable** ([`focus_ancestor_or_self`]) — un campo o
///   su label interior no son fondo;
/// * ningún ancestro con **click** ([`WidgetTree::click_ancestor_or_self`],
///   clásico o con posición) — un control clicable NO enfocable (label de
///   botón, backdrop de un diálogo, scrim) conserva el foco actual;
/// * ningún ancestro con **drag** ([`WidgetTree::drag_ancestor_or_self`]) ni
///   **drag táctil** ([`WidgetTree::touch_drag_ancestor_or_self`]) — una
///   tarjeta arrastrable o un tirador táctil tampoco roban el foco;
/// * ningún ancestro con **scroll proxy** ([`WidgetTree::scroll_proxy`]) — el
///   track/thumb de una scrollbar es una superficie de entrada del scroller,
///   no fondo.
///
/// `on_long_press` NO convierte un área en interactiva para el TAP: el blur
/// de un tap de fondo se conserva aunque el target tenga un handler de long
/// press (un editor real es enfocable por su cuenta; los handles táctiles
/// explícitos siguen excluidos por `on_touch_drag`). El long press se activa
/// igual por su timer, sin enfocar automáticamente.
///
/// `scrollable` NO cuenta: tocar una superficie scrolleable sin handlers es
/// fondo (el PAN ya está excluido aparte; un tap corto puede cerrar el
/// teclado). Un **scroll proxy** (track/thumb de una scrollbar) SÍ cuenta
/// como control interactivo: pulsar la superficie de scroll no limpia el foco.
/// El engine no tiene un marcador genérico de "diálogo/modal" ni
/// un scope de foco: sus paneles/backdrops quedan protegidos SOLO si
/// instalan alguno de esos handlers en su cadena (lo habitual: `on_click`
/// en el backdrop). Un área inerte dentro de un panel modal sin handler se
/// considera fondo — límite documentado, no se inventa un scope modal en
/// este slice. Este blur no toca la máquina de focus traps: con foco en el
/// panel, `Tab` sigue consumiéndose como antes; con foco `None` la
/// navegación global de `Tab` es la existente (deuda previa de la
/// navegación sin scope, no se altera aquí).
///
/// Un id obsoleto/ajeno devuelve `false` (no hay fondo que limpiar), mismo
/// blindaje que los helpers de routing del árbol.
///
/// # Alcance de la precondición
///
/// `focusable` sigue con su default histórico `true`: este slice NO cambia
/// el contrato del árbol ni ignora la raíz. Una app solo obtiene blur de
/// fondo si marca explícitamente su raíz/labels inertes como NO enfocables
/// (`set_focusable(root, false)` / labels no enfocables), que es el fixture
/// real de la app Samsung. Sin esa precondición el objetivo es enfocable y
/// NO es fondo: no se promete blur "global" por defecto.
/// ¿Hay un **scroll proxy** en la cadena de `id`? El track/thumb de una
/// scrollbar se registra como proxy del scroller (`set_scroll_proxy`): es una
/// superficie de entrada del scroll y no debe tratarse como fondo inerte.
fn has_scroll_proxy_ancestor(tree: &WidgetTree, id: WidgetId) -> bool {
    let mut current = Some(id);
    while let Some(widget) = current {
        if tree.scroll_proxy(widget).is_some() {
            return true;
        }
        current = tree.parent(widget);
    }
    false
}

fn is_background_target(tree: &WidgetTree, id: WidgetId) -> bool {
    if !tree.contains(id) {
        return false;
    }
    focus_ancestor_or_self(tree, id).is_none()
        && tree.click_ancestor_or_self(id).is_none()
        && tree.drag_ancestor_or_self(id).is_none()
        && tree.touch_drag_ancestor_or_self(id).is_none()
        && !has_scroll_proxy_ancestor(tree, id)
}

/// Distancia EUCLIDIANA entre dos puntos en px lógicos: mide el
/// desplazamiento del gesto táctil contra [`TOUCH_TAP_MAX_DISTANCE`]
/// (distancia recta inicio→punto actual, NO longitud de camino — ver la
/// DECISIÓN en la doc de la constante).
fn point_distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Centro de dos puntos táctiles en coordenadas lógicas.
fn midpoint(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

/// Despacha `Cancelled` a `widget` si sigue vivo. Devuelve si lo hizo.
fn cancel_pinch(tree: &mut WidgetTree, widget: WidgetId, center: [f32; 2]) -> bool {
    let alive = tree.contains(widget);
    if alive {
        tree.invoke_on_pinch(
            widget,
            &crate::pinch::PinchInfo {
                phase: crate::pinch::PinchPhase::Cancelled,
                scale_delta: 1.0,
                center,
            },
        );
    }
    alive
}

/// Estado interno del drag de ratón (Fase 9): nace al presionar sobre un
/// widget con `on_drag` en su cadena y muere al soltar, al salir el cursor
/// de la ventana (commit) o si el widget capturado es removido. `None` en
/// [`InputState`] = este ciclo press→release no tiene drag: el click sigue
/// su curso normal.
#[derive(Debug, Clone, Copy)]
struct DragState {
    /// Widget RESUELTO que capturó el gesto (el ancestro más cercano con
    /// `on_drag` al presionar): recibe Started/Moved/Ended aunque el cursor
    /// salga de sus bounds — captura, no re-hit-test por movimiento.
    widget: WidgetId,
    /// Posición LÓGICA donde se presionó: origen del slop y del `total`.
    start: [f32; 2],
    /// Última posición DESPACHADA: origen del `delta` de cada `Moved` y del
    /// `Ended` (delta desde el último evento, NO desde el inicio).
    last: [f32; 2],
    /// El slop ya se superó (Started despachado). Pegajoso a propósito:
    /// aunque el cursor vuelva al punto de partida, el click del ciclo ya
    /// quedó suprimido (el gesto movió o intentó mover contenido).
    started: bool,
}

/// Arrastre del thumb del indicador NATIVO de scroll (N2, ratón): nace al
/// presionar dentro del thumb (con el margen transversal de
/// [`SCROLL_INDICATOR_HIT_SLOP`]) y muere en release/CursorLeft/pérdida de foco
/// de ventana/nodo muerto. Captura el eje: el desplazamiento se traduce a
/// offset con la geometría de N1.
#[derive(Debug, Clone, Copy)]
struct IndicatorDrag {
    /// Scroller dueño del thumb.
    scroller: WidgetId,
    /// Eje del thumb: `0` = X, `1` = Y.
    axis: usize,
    /// Posición LÓGICA del press: origen del delta.
    start_pointer: [f32; 2],
    /// Offset del eje en el momento del press.
    start_offset: f32,
    /// Dedo táctil dueño del gesto (`None` = ratón). Solo el `Moved`/`Ended`/
    /// `Cancelled` de ESTE id lo controla; los dedos ajenos se ignoran.
    touch_id: Option<u64>,
}

/// Captura de **drag táctil opt-in** (S0): nace en `Touch::Started` sobre un
/// widget (o ancestro) con `on_touch_drag`; suprime pan/click/long press y
/// nunca toca el foco. Reutiliza las fases y deltas de
/// [`crate::drag::DragInfo`], pero es una máquina SEPARADA del ratón: el
/// `on_drag` del ratón no se amplía a touch.
#[derive(Debug, Clone, Copy)]
struct TouchDragState {
    /// Widget resuelto (ancestro más cercano con `on_touch_drag`).
    widget: WidgetId,
    /// Objetivo CRUDO del `Touch::Started`: se revalida antes de despachar
    /// `Cancelled` (el `DragInfo` no lo expone, pero el estado no debe
    /// sobrevivir a un target muerto).
    target: WidgetId,
    /// Posición lógica del `Touch::Started`: origen del slop y del `total`.
    start: [f32; 2],
    /// Última posición despachada: referencia del `delta` incremental.
    last: [f32; 2],
    /// El slop ya se superó (`Started` despachado). Pegajoso.
    started: bool,
    /// Serial del GESTO de drag táctil: se asigna al instalar la captura y
    /// no cambia durante el gesto (también cuando nunca supera el slop). El
    /// generador salta el 0 al envolver, así que un serial asignado nunca
    /// es 0.
    serial: u64,
}

/// Señal INTERNA del ÚLTIMO cierre de una captura
/// [`TouchDragState`] (`on_touch_drag`, S1).
///
/// Existe porque un `Ended` que nunca superó el slop NO despacha
/// [`DragPhase::Ended`]: sin esta señal la app no tendría forma de saber que
/// una captura existió y se cerró, ni de bombear el frame necesario para
/// recoger el resultado. `started` refleja si la captura llegó a superar el
/// slop (y por tanto si el handler observó fases); `cancelled` distingue un
/// cierre normal (`Ended`, `false`) de una cancelación real
/// (`Touch::Cancelled`, segundo dedo, [`InputState::cancel_touch_gestures`] o
/// widget muerto, `true`).
///
/// No forma parte de la API pública: se consulta con
/// [`InputState::touch_capture_end`].
// Se expone a los tests y al consumidor interno del motor que aún no vive en
// este módulo; la señal es parte del contrato interno del slice.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TouchCaptureEnd {
    /// Serial del gesto cerrado (el mismo que expuso
    /// [`InputState::touch_drag_serial`] mientras estuvo vivo; nunca 0).
    pub(crate) serial: u64,
    /// Widget RESUELTO que tenía la captura. Puede estar muerto si el cierre
    /// ocurrió por su remoción.
    pub(crate) widget: WidgetId,
    /// Objetivo CRUDO del `Touch::Started` de la captura.
    pub(crate) target: WidgetId,
    /// La captura había superado el slop y despachó `Started`.
    pub(crate) started: bool,
    /// El cierre fue una cancelación (sistema, segundo dedo, cancelación
    /// explícita de gestos o widget muerto), no un `Ended` normal.
    pub(crate) cancelled: bool,
}

/// Long press pendiente/activo (S0): nace en `Touch::Started` sobre un widget
/// (o ancestro) con `on_long_press`, con un deadline determinista. El reloj NO
/// vive aquí: la app inyecta `now` en
/// [`InputState::poll_touch_long_press`] y programa el `WaitUntil` con
/// [`InputState::next_touch_long_press_deadline`].
#[derive(Debug, Clone, Copy)]
struct TouchLongPressState {
    /// Widget resuelto (ancestro más cercano con `on_long_press`).
    widget: WidgetId,
    /// Objetivo crudo del press, expuesto en [`LongPressInfo::target`].
    target: WidgetId,
    /// Posición lógica del `Touch::Started`: origen del slop de cancelación.
    start: [f32; 2],
    /// Última posición conocida (para el `Moved`/`Ended` sin eventos nuevos).
    last: [f32; 2],
    /// Instante en que vence [`LONG_PRESS_DELAY`].
    deadline: Instant,
    /// El deadline ya venció y `Started` se despachó UNA vez.
    activated: bool,
    /// Serial del GESTO (no del toque): se asigna al instalar la captura y
    /// no cambia durante el gesto (pendiente o activo). El generador salta el
    /// 0 al envolver, así que un serial asignado nunca es 0.
    serial: u64,
}

/// Último tap CONFIRMADO candidato a primer tap de un doble tap (W1).
///
/// Solo se guarda cuando el tap resolvió un handler `on_double_tap` en su
/// cadena; un tap confirmado sin handler limpia la pareja. El `Touch.id` NO
/// se guarda: los ids de gestos secuenciales no se comparan entre taps.
#[derive(Debug, Clone, Copy)]
struct DoubleTapPending {
    /// Widget RESUELTO (ancestro más cercano con `on_double_tap`).
    handler: WidgetId,
    /// Posición lógica del `Touch::Started` del tap.
    start: [f32; 2],
    /// Instante del `Touch::Ended` que confirmó el tap.
    ended: Instant,
}

/// Captura activa de pinch Android (dos contactos).
#[derive(Debug, Clone, Copy)]
struct PinchTouchState {
    widget: WidgetId,
    first_id: u64,
    second_id: u64,
    first: [f32; 2],
    second: [f32; 2],
    distance: f32,
}

/// Eje de un fling de scroll: contenedor resuelto y velocidad del OFFSET en
/// px lógicos/s (positiva = incrementa el offset).
///
/// Los ejes X e Y se resuelven por SEPARADO al soltar (routing axis-aware):
/// pueden apuntar a contenedores distintos e incluso a submundos distintos de
/// una diagonal.
#[derive(Debug, Clone, Copy)]
struct AxisFling {
    /// Contenedor scrolleable resuelto con `nearest_scrollable_for_axis`.
    container: WidgetId,
    /// Velocidad del offset (NO del dedo) en px lógicos/s.
    velocity: f32,
}

/// Fling táctil activo tras un `Touch::Ended` con pan y muestra reciente.
///
/// El scheduler NO vive aquí: [`InputState::next_scroll_fling_deadline`] expone
/// el deadline y [`InputState::poll_scroll_fling`] integra un tick con el
/// `Instant` inyectado. `None` en [`InputState`] = no hay momentum.
#[derive(Debug, Clone, Copy)]
struct ScrollFling {
    /// Eje X, si tiene velocidad de lanzamiento.
    x: Option<AxisFling>,
    /// Eje Y, si tiene velocidad de lanzamiento (puede ser el mismo nodo).
    y: Option<AxisFling>,
    /// Instante del último tick aplicado (origen de `dt`).
    last_tick: Instant,
    /// Próximo instante en el que toca integrar.
    deadline: Instant,
}

impl ScrollFling {
    /// `true` cuando ambos ejes ya se detuvieron.
    fn finished(&self) -> bool {
        self.x.is_none() && self.y.is_none()
    }
}

/// Último press del ratón izquierdo, para contar clicks consecutivos al
/// estilo `NSEvent.clickCount`.
///
/// Solo ratón: el táctil conserva su `on_double_tap` aparte y siempre deja el
/// conteo en `1`. Un drag que supera [`DRAG_SLOP_PX`](crate::drag::DRAG_SLOP_PX)
/// descarta este estado (el siguiente press arranca en `1`).
#[derive(Debug, Clone, Copy)]
struct MouseClickState {
    /// Conteo acumulado (1 = click simple, 2 = doble, …).
    count: u8,
    /// Instante del press que fijó este estado.
    at: Instant,
    /// Posición LÓGICA del press.
    position: [f32; 2],
    /// Objetivo RESUELTO del click en ese press.
    target: Option<WidgetId>,
    /// Layout ya computado al presionar; scroll no incrementa esta generación.
    layout_generation: u64,
}

/// Estado de input de la app: consume [`WindowEvent`] de winit y produce la
/// semántica del motor (hover/click/scroll/teclado) sobre el [`WidgetTree`].
///
/// La app lo posee (junto al árbol) y le pasa los eventos de ventana ANTES de
/// su manejo propio; después consulta [`InputOutcome`] para marcar el dirty
/// flag y aplicar el cursor. Todos los métodos son CPU puros: testeable sin
/// ventana ni GPU (los tests construyen eventos sintéticos).
///
/// # Foco y teclado
///
/// El foco es propiedad del ÁRBOL (ver [`WidgetTree::set_focus`] /
/// [`WidgetTree::focused`]): [`InputState`] solo lo asigna en el
/// click-to-focus. El estado de teclado (modificadores) sí vive aquí, junto a
/// la posición del cursor, la máquina táctil y la captura de drag del ratón
/// (Fase 9).
///
/// # Contrato de handlers
///
/// Los handlers del árbol se invocan FUERA de cualquier traversal (el árbol
/// los extrae con `take`, llama y restaura, ver
/// [`WidgetTree::invoke_on_click`]), así que un handler puede mutar la UI
/// libremente. Si el widget objetivo quedó obsoleto (fue removido del árbol),
/// el estado relacionado se limpia SIN invocar su handler (invocarlo sería
/// un pánico por id obsoleto).
pub struct InputState {
    /// Widget bajo el cursor (`None` = vacío o fuera de la ventana).
    ///
    /// Guarda el objetivo RESUELTO del hover (bubbling v1: el ancestro más
    /// cercano con handler de hover, o el hit crudo si ninguno lo tiene),
    /// NO el hit crudo: así el estado de hover compara objetivos de
    /// DISPATCH y moverse dentro de un mismo botón (label ↔ padding) no
    /// genera churn de enter/leave.
    hover: Option<WidgetId>,
    /// Widget presionado con el botón izquierdo pendiente de release: el hit
    /// CRUDO del press (lo consumen el foco y el pan táctil). `None` = sin
    /// press.
    pressed: Option<WidgetId>,
    /// Objetivo RESUELTO al que se despachará el click al soltar (bubbling
    /// v1: el ancestro más cercano con `on_click` u `on_click_at`, o el
    /// propio `pressed` si ninguno lo tiene). Se fija al presionar; el release
    /// resuelve su objetivo por el MISMO dominio y solo dispara si ambos
    /// coinciden. `None` = sin press (o press sin objetivo).
    click_target: Option<WidgetId>,
    /// Último press del ratón izquierdo para contar clicks consecutivos
    /// (`NSEvent.clickCount`). Se descarta al superar el slop de drag y en
    /// gestos táctiles; ver [`MouseClickState`].
    mouse_click: Option<MouseClickState>,
    /// Captura de drag de ratón activa (Fase 9): el ancestro con handler
    /// `on_drag` resuelto al presionar (junto al resto del estado del
    /// mouse). `None` = este ciclo no tiene drag (o no hay press).
    drag_state: Option<DragState>,
    /// Arrastre del thumb del indicador NATIVO (N2). `None` = sin arrastre.
    indicator_drag: Option<IndicatorDrag>,
    /// Captura de drag táctil opt-in (S0), independiente del ratón.
    touch_drag_state: Option<TouchDragState>,
    /// Long press pendiente o ya activo (S0). `None` = sin long press en este
    /// gesto (o ya cerrado).
    touch_long_press: Option<TouchLongPressState>,
    /// Último tap confirmado candidato a doble tap (W1). Se pierde en
    /// reset/cancelaciones, segundo dedo, pan/scroll/drag táctil, long press
    /// ACTIVADO (una captura pendiente no invalida la pareja) y cualquier
    /// gesto que no sea tap.
    double_tap_pending: Option<DoubleTapPending>,
    /// Último serial asignado a una captura de long press (0 = ninguno aún).
    /// Monotónico por gesto con `wrapping_add(1)` saltando el 0: dos gestos
    /// nunca comparten serial dentro de la vida útil del estado. Se consulta
    /// con [`Self::active_long_press_serial`].
    long_press_serial_seq: u64,
    /// Último serial asignado a una captura de drag táctil (0 = ninguno aún).
    /// Monotónico por gesto con `wrapping_add(1)` saltando el 0: dos gestos
    /// nunca comparten serial dentro de la vida útil del estado. Se consulta
    /// con [`Self::touch_drag_serial`].
    touch_drag_serial_seq: u64,
    /// Señal del ÚLTIMO cierre de una captura `on_touch_drag` (S1). Persiste
    /// hasta el siguiente `Touch::Started` o [`Self::reset`] para que la app
    /// pueda bombear un frame aunque el cierre no haya despachado ninguna
    /// fase (un `Ended` sin slop). Se consulta con
    /// [`Self::touch_capture_end`].
    touch_capture_end: Option<TouchCaptureEnd>,
    /// Muestras del dedo activo para estimar el flick al soltar. El tracker es
    /// acotado y puro (ver `fling`); no dispara nada por sí solo. La velocidad
    /// es la MEDIA `oldest→newest` de la ventana reciente (100 ms; última
    /// muestra ≤ 40 ms), sin weighting ni extrapolación.
    touch_fling: fling::TouchTracker,
    /// Momentum de scroll activo tras un pan táctil. Se cancela al primer
    /// `Started` nuevo, rueda, press de ratón, cancelación de gestos o reset.
    scroll_fling: Option<ScrollFling>,
    /// Estado de teclado (modificadores vigentes y traducción de
    /// `KeyEvent` a [`crate::keyboard::KeyInfo`]); el FOCO no vive aquí.
    keyboard: crate::keyboard::KeyboardState,
    /// Última posición LÓGICA conocida del cursor (px lógicos). Los
    /// `MouseInput` de winit NO traen posición: se hit-testea con la última
    /// conocida. `None` hasta el primer `CursorMoved`.
    cursor: Option<[f32; 2]>,
    /// Id del gesto táctil activo (single-touch hasta que un ancestro opta a
    /// pinch): `Some(id)` desde `Touch::Started` hasta `Ended`/`Cancelled`.
    /// En desktop jamás se fija (no llega touch).
    active_touch: Option<u64>,
    /// Captura pinch Android; al reconocerla cancela el gesto single-touch
    /// previo para que no termine convertido en tap o pan.
    pinch_touch: Option<PinchTouchState>,
    /// Widget capturado durante el `PinchGesture` nativo de winit (macOS/iOS).
    pinch_native_target: Option<WidgetId>,
    /// Posición LÓGICA donde empezó el gesto táctil activo: mide el
    /// desplazamiento total contra [`TOUCH_TAP_MAX_DISTANCE`] (slop del
    /// tap). `None` = sin gesto.
    touch_start: Option<[f32; 2]>,
    /// El gesto activo ya hizo PAN (superó el slop y scrolleó): pegajoso a
    /// propósito — soltar después de un pan NO es click aunque el dedo
    /// vuelva al punto de partida.
    touch_panned: bool,
    /// Lo tocado se ocultó con el dedo apoyado: este toque ya no puede ser un
    /// tap, aunque vuelva a mostrarse.
    touch_lost: bool,
    /// Última [`WidgetTree::loss_epoch`] revisada por
    /// [`Self::cancel_lost_targets`].
    seen_losses: u64,
    /// Icono de cursor DESEADO actual (solo cambia en transiciones; la app
    /// lo aplica cuando `InputOutcome::cursor_changed` es `true`).
    cursor_icon: CursorIcon,
}

impl Default for InputState {
    fn default() -> Self {
        Self::new()
    }
}

impl InputState {
    /// Estado inicial: sin hover, sin press, sin posición de cursor
    /// conocida, sin captura de drag, sin gesto táctil, sin modificadores
    /// pulsados y con el cursor por defecto. El foco arranca en el árbol
    /// (sin foco).
    #[must_use]
    pub fn new() -> Self {
        Self {
            hover: None,
            pressed: None,
            click_target: None,
            mouse_click: None,
            drag_state: None,
            indicator_drag: None,
            touch_drag_state: None,
            touch_long_press: None,
            double_tap_pending: None,
            long_press_serial_seq: 0,
            touch_drag_serial_seq: 0,
            touch_capture_end: None,
            touch_fling: fling::TouchTracker::default(),
            scroll_fling: None,
            keyboard: crate::keyboard::KeyboardState::new(),
            cursor: None,
            active_touch: None,
            pinch_touch: None,
            pinch_native_target: None,
            touch_start: None,
            touch_panned: false,
            touch_lost: false,
            seen_losses: 0,
            cursor_icon: CursorIcon::Default,
        }
    }

    /// Widget RESUELTO del hover actual según el último evento (bubbling v1:
    /// el ancestro más cercano con handler de hover, o el hit crudo si
    /// ninguno lo tiene). `None` = cursor fuera o sobre nada.
    #[must_use]
    pub fn hover(&self) -> Option<WidgetId> {
        self.hover
    }

    /// Modificadores de teclado vigentes (`Shift`/`Ctrl`/`Alt`/`Super`),
    /// actualizados con cada `WindowEvent::ModifiersChanged` y adjuntados a
    /// los [`crate::keyboard::KeyInfo`] que se enrutan al widget enfocado.
    #[must_use]
    pub fn modifiers(&self) -> KeyModifiers {
        self.keyboard.modifiers()
    }

    /// Icono de cursor deseado: `Pointer` cuando el widget bajo el cursor (o
    /// un ancestro suyo) tiene handler de click, o cuando hay un scrolleable
    /// en su cadena; `Default` en el resto. La app lo aplica solo cuando
    /// `InputOutcome::cursor_changed` lo indica.
    #[must_use]
    pub fn cursor_icon(&self) -> CursorIcon {
        self.cursor_icon
    }

    /// Última posición LÓGICA conocida del cursor (`None` hasta el primer
    /// `CursorMoved`).
    #[must_use]
    pub fn cursor_position(&self) -> Option<[f32; 2]> {
        self.cursor
    }

    /// Id del gesto táctil activo (`None` = sin gesto en curso). Diagnóstico
    /// y tests: la app no lo consume (la máquina táctil es interna).
    #[must_use]
    pub fn active_touch(&self) -> Option<u64> {
        self.active_touch
    }

    /// Deadline del long press PENDIENTE (`None` = no hay ninguno, ya se
    /// activó o el gesto terminó). La app lo combina con sus otros timers
    /// (IME) y programa `ControlFlow::WaitUntil` SOLO mientras exista; no
    /// debe hacer polling ni repintar por sí misma.
    #[must_use]
    pub fn next_touch_long_press_deadline(&self) -> Option<Instant> {
        self.touch_long_press
            .filter(|state| !state.activated)
            .map(|state| state.deadline)
    }

    /// Comprueba si el long press pendiente venció en `now` y, si procede,
    /// despacha `LongPressPhase::Started` UNA sola vez con la posición lógica
    /// actual. Sin deadline pendiente, con el gesto ya activo o si el target
    /// murió es no-op (en el último caso el gesto se descarta sin invocar ids
    /// obsoletos).
    ///
    /// La app debe llamarlo al despertar del `WaitUntil` y en el camino de
    /// eventos pertinente ANTES de volver a programar; el reloj es explícito
    /// para que los tests sean deterministas (sin sleeps).
    pub fn poll_touch_long_press(&mut self, tree: &mut WidgetTree, now: Instant) -> InputOutcome {
        let lost = self.cancel_lost_targets(tree);
        self.poll_live_long_press(tree, now).or_repaint(lost)
    }

    fn poll_live_long_press(&mut self, tree: &mut WidgetTree, now: Instant) -> InputOutcome {
        let Some(state) = self.touch_long_press else {
            return InputOutcome::NOTHING;
        };
        if state.activated || now < state.deadline {
            return InputOutcome::NOTHING;
        }
        if self.active_touch.is_none() {
            // El gesto ya no existe (p. ej. reset parcial): no se dispara.
            self.touch_long_press = None;
            return InputOutcome::NOTHING;
        }
        // Ids muertos ANTES del dispatch: se descarta en silencio (jamás un
        // pánico por id obsoleto). Después del handler se revalida otra vez.
        if !tree.contains(state.widget)
            || !tree.contains(state.target)
            || tree.is_display_hidden(state.target)
        {
            // Target muerto u oculto antes del deadline: se cancela el gesto completo
            // (sin pan/click posterior) sin invocar ids obsoletos.
            self.touch_long_press = None;
            self.pressed = None;
            self.click_target = None;
            self.touch_panned = true;
            return InputOutcome::NOTHING;
        }
        // La posición del long press es la ÚLTIMA del GESTO TÁCTIL, no el
        // cursor compartido con el ratón: en un despertar de timer sin evento
        // Touch el cursor del ratón puede estar en otro sitio.
        let position = state.last;
        if let Some(current) = self.touch_long_press.as_mut() {
            current.activated = true;
            current.last = position;
        }
        // La activación suprime el click del ciclo: el consumidor decide el
        // foco (la infraestructura NO llama a `set_focus`).
        self.click_target = None;
        // Un long press activado nunca puede ser la mitad de un doble tap.
        self.double_tap_pending = None;
        let info = LongPressInfo {
            phase: LongPressPhase::Started,
            position,
            target: state.target,
        };
        tree.invoke_on_long_press(state.widget, &info);
        // El handler puede remover su widget o el target: el gesto se cierra
        // sin más eventos (los Moved/Ended no deben tocar ids muertos).
        if let Some(current) = self.touch_long_press
            && (!tree.contains(current.widget) || !tree.contains(current.target))
        {
            self.touch_long_press = None;
        }
        InputOutcome {
            repaint: true,
            cursor_changed: false,
        }
    }

    /// Serial del gesto de long press que está ACTIVO ahora mismo.
    ///
    /// Devuelve `Some(serial)` solo cuando hay una captura de long press viva
    /// y ya despachó [`LongPressPhase::Started`]. El serial identifica el
    /// GESTO: es estable en todos sus `Moved`, en los polls repetidos y hasta
    /// su cierre, y cambia en el gesto siguiente. `None` antes de la
    /// activación (estado nuevo o gesto pendiente), tras `Ended`/UP, tras
    /// `Cancelled`, tras [`Self::cancel_touch_gestures`] y cuando la remoción
    /// del owner/target cierra la captura (las rutas de dispatch lo detectan
    /// con `contains` y descartan el estado). Una remoción externa se observa
    /// en la siguiente ruta que procesa el gesto; el getter no recibe el
    /// árbol.
    ///
    /// Señal INTERNA del motor (no forma parte de la API pública): permite
    /// distinguir una activación concreta sin timers ni depender del foco.
    #[must_use]
    pub(crate) fn active_long_press_serial(&self) -> Option<u64> {
        self.touch_long_press
            .filter(|state| state.activated)
            .map(|state| state.serial)
    }

    /// Widget capturado AHORA MISMO por el drag táctil opt-in.
    ///
    /// Devuelve el widget RESUELTO (el ancestro más cercano con
    /// `on_touch_drag`, ver [`WidgetTree::touch_drag_ancestor_or_self`]), no el
    /// objetivo crudo del toque. La captura existe desde el `Touch::Started`
    /// sobre esa cadena, ANTES de superar el slop: un tap corto sobre un
    /// handle también la expone, aunque el gesto nunca llegue a despachar el
    /// `Started` de [`DragInfo`]. Se mantiene estable durante los `Moved`.
    ///
    /// `None` sin gesto, tras `Ended`/`Cancelled`, tras
    /// [`Self::cancel_touch_gestures`], cuando un segundo dedo cancela la
    /// captura (v1 single-touch: no hay transferencia al dedo ajeno) y cuando
    /// las rutas de dispatch detectan el widget muerto. Una remoción externa
    /// se observa en la siguiente ruta que procesa el gesto; el getter no
    /// recibe el árbol.
    ///
    /// Señal INTERNA del motor (no forma parte de la API pública): permite al
    /// consumidor reconocer que un cierre arrancó sobre un handle en lugar de
    /// sobre contenido arbitrario.
    #[must_use]
    pub(crate) fn touch_drag_target(&self) -> Option<WidgetId> {
        self.touch_drag_state.map(|state| state.widget)
    }

    /// Serial del gesto de drag táctil que tiene una captura AHORA MISMO.
    ///
    /// Devuelve `Some(serial)` desde el `Touch::Started` que instala la
    /// captura hasta su cierre, aunque el dedo nunca supere el slop. El serial
    /// identifica el GESTO: es estable durante todos sus `Moved` y el cierre
    /// registrado en [`Self::touch_capture_end`] conserva el mismo valor.
    /// `None` sin captura, tras `Ended`/`Cancelled`, tras
    /// [`Self::cancel_touch_gestures`], cuando un segundo dedo cancela la
    /// captura y cuando las rutas de dispatch detectan el widget muerto.
    ///
    /// Señal INTERNA del motor (no forma parte de la API pública).
    // Aún sin consumidores fuera de los tests de este módulo; la señal es
    // parte del contrato interno del slice.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn touch_drag_serial(&self) -> Option<u64> {
        self.touch_drag_state.map(|state| state.serial)
    }

    /// Señal del ÚLTIMO cierre de una captura `on_touch_drag`.
    ///
    /// `None` mientras no haya cerrado ninguna captura, tras [`Self::reset`]
    /// y desde el siguiente `Touch::Started` que inicia un gesto nuevo (ese
    /// gesto limpia la señal anterior al instalar su propia captura). En los
    /// demás eventos persiste: un `Ended` sin slop, un `Cancelled`, un
    /// segundo dedo, [`Self::cancel_touch_gestures`] o la remoción del widget
    /// dejan aquí el cierre con `started`/`cancelled` reales. Un `Ended` sin
    /// slop no invoca el handler, así que esta señal es la única forma de que
    /// la app sepa que debe bombear un frame.
    ///
    /// Señal INTERNA del motor (no forma parte de la API pública).
    #[must_use]
    pub(crate) fn touch_capture_end(&self) -> Option<TouchCaptureEnd> {
        self.touch_capture_end
    }

    /// Deadline del próximo tick de fling (`None` = sin momentum). La app lo
    /// combina con los demás timers y programa `WaitUntil`; al agotarse el
    /// fling este getter vuelve a `None` y el loop regresa a `Wait`.
    #[must_use]
    pub(crate) fn next_scroll_fling_deadline(&self) -> Option<Instant> {
        self.scroll_fling
            .as_ref()
            .filter(|fling| !fling.finished())
            .map(|fling| fling.deadline)
    }

    /// Integra UN tick de fling con el instante inyectado.
    ///
    /// * Solo escribe offsets con [`WidgetTree::set_scroll_offset`]: nunca
    ///   invalida layout, no hace bounce ni chaining.
    /// * Por eje: guarda `contains`, resuelve `before`/`intended`, llama al
    ///   setter UNA vez y NO relee offset/max del contenedor después del
    ///   `on_scroll` (puede removerlo o re-entrar; ver KI-29); solo se
    ///   consulta liveness/topología. El clamp se detecta comparando el valor
    ///   APLICADO devuelto con `intended`.
    /// * Un eje se detiene si el nodo murió, quedó DESCOLGADO de la raíz
    ///   activa (keep-alive detached), ya no es scrolleable, no tiene
    ///   recorrido, el clamp absorbió el delta, no hubo cambio efectivo o la
    ///   velocidad decaída cae por debajo del umbral.
    ///
    /// Los ejes X/Y pueden apuntar al MISMO nodo: el eje Y revalida
    /// `contains` y la ALCANCE topológica (padres→raíz) tras el callback de X
    /// —sin leer offset/max— y reutiliza el offset APLICADO devuelto por el
    /// setter del eje X. Si X descolgó el nodo compartido, Y no ejecuta su
    /// segundo setter.
    pub(crate) fn poll_scroll_fling(
        &mut self,
        tree: &mut WidgetTree,
        now: Instant,
    ) -> InputOutcome {
        let lost = self.cancel_lost_targets(tree);
        self.poll_live_scroll_fling(tree, now).or_repaint(lost)
    }

    fn poll_live_scroll_fling(&mut self, tree: &mut WidgetTree, now: Instant) -> InputOutcome {
        let Some(fling) = self.scroll_fling.as_mut() else {
            return InputOutcome::NOTHING;
        };
        if now < fling.deadline {
            return InputOutcome::NOTHING;
        }
        let raw_dt = now.saturating_duration_since(fling.last_tick);
        if raw_dt.is_zero() {
            // Un despertar antes de que avance el reloj no integra nada; se
            // reprograma sin tocar offsets ni velocidades.
            fling.deadline = now + fling::TICK;
            return InputOutcome::NOTHING;
        }
        let dt = raw_dt.min(fling::MAX_DT);
        fling.last_tick = now;
        let mut repaint = false;
        // Contenedores/direcciones ORIGINALES del fling: al terminar se usa la
        // dirección del gesto para elegir el punto de snap. Se captura antes
        // de que los ejes se vayan apagando en el bucle.
        let mut fling_containers: Vec<(WidgetId, [f32; 2])> = Vec::new();
        let axis_direction = |velocity: f32| {
            if velocity > 0.0 {
                1.0
            } else if velocity < 0.0 {
                -1.0
            } else {
                0.0
            }
        };
        if let Some(state) = fling.x {
            fling_containers.push((state.container, [axis_direction(state.velocity), 0.0]));
        }
        if let Some(state) = fling.y {
            let direction = axis_direction(state.velocity);
            if let Some(entry) = fling_containers
                .iter_mut()
                .find(|(id, _)| *id == state.container)
            {
                entry.1[1] = direction;
            } else {
                fling_containers.push((state.container, [0.0, direction]));
            }
        }
        // Elegibilidad calculada ANTES de cualquier setter. Tras un callback
        // `on_scroll` no se vuelven a leer `scrollable`/`scroll_max` del id
        // afectado.
        let x_eligible = fling
            .x
            .is_some_and(|state| fling_axis_tickable(tree, state.container, 0));
        let y_eligible = fling
            .y
            .is_some_and(|state| fling_axis_tickable(tree, state.container, 1));
        let mut last_applied: Option<(WidgetId, [f32; 2])> = None;

        for axis in 0..2 {
            let Some(state) = (if axis == 0 { fling.x } else { fling.y }) else {
                continue;
            };
            let container = state.container;
            // El callback de un eje anterior pudo remover ESTE contenedor
            // (mismo nodo en X/Y) o cualquier ancestro. Tras el callback del
            // primer eje, para el MISMO nodo este es el único guard de árbol.
            if !tree.contains(container) {
                if axis == 0 {
                    fling.x = None;
                } else {
                    fling.y = None;
                }
                continue;
            }
            let already_set = last_applied.is_some_and(|(id, _)| id == container);
            // Para el eje Y con OTRO contenedor se revalida alcance/estado
            // después del callback de X (id distinto: no se relee el nodo que
            // disparó `on_scroll`). Si X/Y comparten nodo, `y_eligible` se
            // calculó antes del setter de X, pero su callback pudo DESCOLGAR
            // el nodo sin removerlo: se revalida solo topología/liveness
            // (`contains`+padres), nunca offset/max.
            let eligible = if axis == 0 {
                x_eligible
            } else if already_set {
                y_eligible && reachable_from_root(tree, container)
            } else {
                fling_axis_tickable(tree, container, axis)
            };
            if !eligible {
                if axis == 0 {
                    fling.x = None;
                } else {
                    fling.y = None;
                }
                continue;
            }

            let before = match last_applied {
                Some((id, applied)) if id == container => applied,
                _ => tree.scroll_offset(container),
            };
            let distance = fling::integration_distance(state.velocity, dt);
            let mut intended = before[axis] + distance;
            // `scroll-snap-stop: always`: el fling no puede saltarse ese punto.
            // Se limita el offset y el eje termina en el snap-stop.
            let snap_stopped = if let Some(limit) =
                tree.snap_stop_limit(container, axis, before[axis], intended)
            {
                intended = limit;
                true
            } else {
                false
            };
            let mut next = before;
            next[axis] = intended;
            // ÚNICA escritura del eje. El retorno es la fuente de verdad del
            // clamp; NO se relee el id después porque `on_scroll` pudo
            // haberlo removido.
            let applied = tree.set_scroll_offset(container, next);
            repaint = repaint || applied != before;
            last_applied = Some((container, applied));
            // `on_scroll` pudo remover el contenedor (incluido el MISMO nodo
            // de X/Y). `contains` es la única comprobación segura después del
            // callback: no se relee offset/max del id.
            let alive_after = tree.contains(container);
            let applied_axis = applied[axis];
            let clamped = (applied_axis - intended).abs() > fling::EPSILON;
            let unchanged = (applied_axis - before[axis]).abs() <= fling::EPSILON;
            let next_velocity = fling::decayed_velocity(state.velocity, dt);
            if !alive_after
                || clamped
                || unchanged
                || snap_stopped
                || next_velocity.abs() < fling::STOP_VELOCITY
            {
                if axis == 0 {
                    fling.x = None;
                } else {
                    fling.y = None;
                }
            } else {
                let next_state = AxisFling {
                    container,
                    velocity: next_velocity,
                };
                if axis == 0 {
                    fling.x = Some(next_state);
                } else {
                    fling.y = Some(next_state);
                }
            }
        }

        let finished = fling.finished();
        if !finished {
            fling.deadline = now + fling::TICK;
        }
        if finished {
            self.scroll_fling = None;
            // Fin del fling (umbral, tope o snap-stop): ajuste de snap por eje
            // con la dirección ORIGINAL del gesto.
            for (container, directions) in fling_containers {
                if tree.contains(container) {
                    let _ = tree.start_scroll_snap_at(container, directions, now);
                }
            }
        }
        InputOutcome {
            repaint,
            cursor_changed: false,
        }
    }

    /// Cancela el momentum activo (nuevo gesto, rueda, press, pérdida de
    /// foco…). Devuelve si había un fling vivo. No repinta por sí solo.
    fn cancel_scroll_fling(&mut self) -> bool {
        self.scroll_fling.take().is_some()
    }

    /// Cancela solo los ejes del fling que desplazan `scroller` (E3): iniciar
    /// autoscroll en ese scroller y el momentum son mutuamente excluyentes.
    fn cancel_scroll_fling_for(&mut self, scroller: WidgetId) -> bool {
        let Some(fling) = self.scroll_fling.as_mut() else {
            return false;
        };
        let mut cancelled = false;
        if fling.x.is_some_and(|axis| axis.container == scroller) {
            fling.x = None;
            cancelled = true;
        }
        if fling.y.is_some_and(|axis| axis.container == scroller) {
            fling.y = None;
            cancelled = true;
        }
        if fling.finished() {
            self.scroll_fling = None;
        }
        cancelled
    }

    /// Cancela las interacciones cuyo destino se ocultó, se descolgó o se
    /// eliminó desde la última revisión. Devuelve si hay que repintar.
    ///
    /// Corre en puntos seguros, sin préstamos del árbol: al empezar cada evento
    /// o sondeo, después de los callbacks de un evento que aún va a entregar
    /// algo más, y en cada vuelta del bucle de la app. Sin pérdidas nuevas
    /// cuesta una comparación.
    ///
    /// * El gesto no pasa a otro widget ni se reanuda si el destino vuelve a
    ///   mostrarse: hay que soltar y empezar de nuevo.
    /// * El destino recibe `Cancelled` una vez, solo si sigue vivo y ya había
    ///   recibido `Started`. Nunca `Ended` ni click.
    /// * Deshacer lo que ya aplicó durante el gesto es decisión de la app.
    pub(crate) fn cancel_lost_targets(&mut self, tree: &mut WidgetTree) -> bool {
        let mut repaint = false;
        // Un `Cancelled` puede ocultar otro destino. Termina: cada vuelta con
        // callbacks cierra al menos una captura y aquí no se abre ninguna.
        while self.seen_losses != tree.loss_epoch() {
            let since = std::mem::replace(&mut self.seen_losses, tree.loss_epoch());
            repaint |= self.cancel_targets_lost_since(tree, since);
        }
        repaint
    }

    fn cancel_targets_lost_since(&mut self, tree: &mut WidgetTree, since: u64) -> bool {
        tree.stop_lost_autoscroll(since);
        if self
            .click_target
            .is_some_and(|id| tree.lost_since(id, since))
        {
            self.click_target = None;
            self.mouse_click = None;
        }
        if self
            .double_tap_pending
            .is_some_and(|pending| tree.lost_since(pending.handler, since))
        {
            self.double_tap_pending = None;
        }
        // Un `pressed` ELIMINADO no anula el tap: al reconstruir la etiqueta
        // de un botón, el botón sigue siendo el destino del click.
        if self.active_touch.is_some()
            && let Some(pressed) = self.pressed.filter(|id| tree.contains(*id))
            && tree.lost_since(pressed, since)
        {
            self.touch_lost = true;
            self.click_target = None;
            if tree.scroller_lost_since(pressed, since) {
                self.consume_lost_touch();
            }
        }
        if let Some(fling) = self.scroll_fling.as_mut() {
            for axis in [&mut fling.x, &mut fling.y] {
                if axis.is_some_and(|axis| tree.lost_since(axis.container, since)) {
                    *axis = None;
                }
            }
            if fling.finished() {
                self.scroll_fling = None;
            }
        }

        let mut repaint = false;
        if let Some(drag) = self.indicator_drag
            && tree.lost_since(drag.scroller, since)
        {
            // Sin scroll snap: el arrastre de la barra no se confirma.
            self.indicator_drag = None;
            tree.set_scroll_indicator_drag(None);
            if drag.touch_id.is_some() {
                self.consume_lost_touch();
            }
            repaint = true;
        }
        if let Some(state) = self.drag_state
            && tree.lost_since(state.widget, since)
        {
            self.drag_state = None;
            if tree.contains(state.widget) {
                self.click_target = None;
                if state.started {
                    let info = self.cancelled_drag(state.start, state.last);
                    tree.invoke_on_drag(state.widget, &info);
                    repaint = true;
                }
            }
        }
        if let Some(state) = self.touch_drag_state
            && tree.lost_since(state.widget, since)
        {
            self.record_touch_capture_end(state, true);
            self.touch_drag_state = None;
            self.consume_lost_touch();
            if state.started && tree.contains(state.widget) {
                let info = self.cancelled_drag(state.start, state.last);
                tree.invoke_on_touch_drag(state.widget, &info);
            }
            // También sin fases: la app recoge el cierre en el frame siguiente.
            repaint = true;
        }
        if let Some(state) = self.touch_long_press
            && (tree.lost_since(state.widget, since) || tree.lost_since(state.target, since))
        {
            self.touch_long_press = None;
            if state.activated {
                self.consume_lost_touch();
                if tree.contains(state.widget) && tree.contains(state.target) {
                    let info = LongPressInfo {
                        phase: LongPressPhase::Cancelled,
                        position: state.last,
                        target: state.target,
                    };
                    tree.invoke_on_long_press(state.widget, &info);
                    repaint = true;
                }
            }
        }
        if let Some(pinch) = self.pinch_touch
            && tree.lost_since(pinch.widget, since)
        {
            self.pinch_touch = None;
            repaint |= cancel_pinch(tree, pinch.widget, midpoint(pinch.first, pinch.second));
        }
        if let Some(target) = self.pinch_native_target
            && tree.lost_since(target, since)
        {
            self.pinch_native_target = None;
            repaint |= cancel_pinch(tree, target, self.cursor.unwrap_or([0.0, 0.0]));
        }
        repaint
    }

    /// El dedo activo se queda sin gesto: hasta que se levante, sus eventos no
    /// desplazan, no pulsan y no lanzan inercia.
    fn consume_lost_touch(&mut self) {
        self.touch_lost = true;
        self.pressed = None;
        self.click_target = None;
        self.double_tap_pending = None;
        self.touch_panned = true;
        self.touch_fling.reset();
    }

    fn cancelled_drag(&self, start: [f32; 2], last: [f32; 2]) -> DragInfo {
        DragInfo {
            phase: DragPhase::Cancelled,
            position: last,
            delta: [0.0, 0.0],
            total: delta_between(start, last),
            modifiers: self.keyboard.modifiers(),
        }
    }

    /// Cancela cualquier captura táctil nueva (drag táctil y long press) o
    /// pinch, despachando `Cancelled` si ya había empezado, y limpia el gesto
    /// táctil (pressed/click/hover). La usa la app en `Focused(false)` y en
    /// `Suspended`; también sirve al segundo dedo para no transferir la
    /// captura. El FOCO no se toca. La pareja de doble tap pendiente también
    /// se descarta: una cancelación no puede emparejar con un tap posterior.
    pub fn cancel_touch_gestures(&mut self, tree: &mut WidgetTree) -> InputOutcome {
        let lost = self.cancel_lost_targets(tree);
        self.cancel_live_touch_gestures(tree).or_repaint(lost)
    }

    fn cancel_live_touch_gestures(&mut self, tree: &mut WidgetTree) -> InputOutcome {
        // Sin gesto táctil, captura nueva ni momentum no hay nada que
        // cancelar: un drag de RATÓN activo conserva su `pressed`/hover (su
        // release lo cierra como siempre). Esto evita que perder el foco de
        // ventana deje un drag de ratón colgado.
        if self.active_touch.is_none()
            && self.pinch_touch.is_none()
            && self.pinch_native_target.is_none()
            && self.touch_long_press.is_none()
            && self.touch_drag_state.is_none()
            && self.scroll_fling.is_none()
            && self.double_tap_pending.is_none()
            && self.indicator_drag.is_none()
        {
            return InputOutcome::NOTHING;
        }
        // Pérdida de foco de ventana/Suspended: el arrastre del thumb nativo
        // también termina (no puede sobrevivir sin receives de ratón).
        let indicator_ended = self.finish_indicator_drag(tree);
        let mut repaint = self.cancel_touch_captures(tree, true);
        if let Some(pinch) = self.pinch_touch.take() {
            tree.invoke_on_pinch(
                pinch.widget,
                &crate::pinch::PinchInfo {
                    phase: crate::pinch::PinchPhase::Cancelled,
                    scale_delta: 1.0,
                    center: midpoint(pinch.first, pinch.second),
                },
            );
            repaint = true;
        }
        if let Some(target) = self.pinch_native_target.take() {
            tree.invoke_on_pinch(
                target,
                &crate::pinch::PinchInfo {
                    phase: crate::pinch::PinchPhase::Cancelled,
                    scale_delta: 1.0,
                    center: self.cursor.unwrap_or([0.0, 0.0]),
                },
            );
            repaint = true;
        }
        let fling_cancelled = self.cancel_scroll_fling();
        self.touch_fling.reset();
        let pressed_cleared = self.pressed.take().is_some();
        self.click_target = None;
        self.active_touch = None;
        self.touch_start = None;
        self.touch_panned = false;
        let hover = self.clear_hover(tree);
        repaint = repaint || pressed_cleared || fling_cancelled || indicator_ended || hover.repaint;
        InputOutcome {
            repaint,
            cursor_changed: hover.cursor_changed,
        }
    }

    /// Olvida TODO el estado de input (hover/press/click, captura de drag o
    /// pinch, cursor/gesto táctil y modificadores) SIN invocar handlers: para
    /// cuando el árbol se
    /// reemplaza por completo y los ids del estado previo pueden estar
    /// obsoletos. La ÚNICA excepción son los contadores internos de seriales
    /// de long press y drag táctil: sobreviven al reset para no reutilizar
    /// una señal ya consumida (misma convención que el serial de IME del
    /// árbol). La señal `touch_capture_end` sí se limpia.
    ///
    /// El FOCO no se limpia aquí porque vive en el [`WidgetTree`]: la app
    /// debe llamar `tree.set_focus(None)` si reemplaza el árbol (un id de
    /// foco obsoleto quedaría apuntando a un widget que ya no existe).
    pub fn reset(&mut self) {
        let long_press_serial_seq = self.long_press_serial_seq;
        let touch_drag_serial_seq = self.touch_drag_serial_seq;
        *self = Self::new();
        self.long_press_serial_seq = long_press_serial_seq;
        self.touch_drag_serial_seq = touch_drag_serial_seq;
    }

    /// Procesa un `WindowEvent` de winit y devuelve los efectos colaterales.
    ///
    /// * `viewport`: tamaño LÓGICO actual de la ventana (`renderer.logical_size()`).
    /// * `scale_factor`: el de la ventana; el cursor físico se pasa a lógico
    ///   dividiendo por él (`position / scale`). Un scale ≤ 0 se trata como 1.
    ///
    /// Los eventos que no son de input se ignoran (`InputOutcome::NOTHING`);
    /// `Focused` lo maneja la app (repinta por transición, ya existente).
    ///
    /// Para el long press (S0) el reloj lo inyecta el llamador: esta firma
    /// usa `Instant::now()`; la variante determinista es
    /// [`Self::handle_window_event_at`] (los tests y la app que ya captura
    /// `now` para el scheduler la usan).
    pub fn handle_window_event(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        event: &WindowEvent,
        scale_factor: f64,
    ) -> InputOutcome {
        self.handle_window_event_at(tree, viewport, event, scale_factor, Instant::now())
    }

    /// Variante de [`Self::handle_window_event`] con el instante del evento
    /// INYECTADO: arma el deadline del long press como `now + LONG_PRESS_DELAY`
    /// y hace la máquina 100 % determinista (sin sleeps en tests). El resto de
    /// la semántica es idéntica.
    ///
    /// RELOJ: se espera un reloj MONOTÓNICO (los `Instant` de `std` lo son).
    /// Un `now` ANTERIOR al timestamp guardado de la pareja de doble tap no
    /// empareja (falla cerrada: la resta temporal es `None`) y ese tap se
    /// gestiona como no coincidente, igual que cualquier otra pareja que no
    /// cumple los umbrales.
    pub fn handle_window_event_at(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        event: &WindowEvent,
        scale_factor: f64,
        now: Instant,
    ) -> InputOutcome {
        if is_user_interaction(event) {
            tree.note_user_interaction();
        }
        // Antes de todo: nada de este evento puede llegar a un destino perdido.
        let lost = self.cancel_lost_targets(tree);
        self.dispatch_window_event(tree, viewport, event, scale_factor, now)
            .or_repaint(lost)
    }

    fn dispatch_window_event(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        event: &WindowEvent,
        scale_factor: f64,
        now: Instant,
    ) -> InputOutcome {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                // FÍSICO → LÓGICO: `position / scale_factor` (la convención
                // de winit: el hit-testing y el layout viven en lógicos).
                let scale = if scale_factor > 0.0 {
                    scale_factor
                } else {
                    1.0
                };
                self.cursor = Some([(position.x / scale) as f32, (position.y / scale) as f32]);
                // N2: durante el arrastre del thumb nativo NO corre hover ni
                // drag de widgets; solo se traduce el delta a offset.
                if self.indicator_drag.is_some() {
                    return self.handle_indicator_drag_move(tree);
                }
                // El hover sigue el flujo de siempre (bubbling intacto); el
                // drag de este ciclo, si hay captura, se procesa encima y
                // solo suma su repaint. OJO: evaluar SIEMPRE ambos (el `||`
                // con cortocircuito saltaría el drag cuando el hover
                // transitó).
                let mut outcome = self.update_hover(tree, viewport);
                // El hover pudo ocultar el destino del arrastre.
                outcome.repaint |= self.cancel_lost_targets(tree);
                let drag = self.handle_drag_move(tree);
                outcome.repaint = outcome.repaint || drag.repaint;
                // E3: un drag que arranca autoscroll cancela el fling del
                // MISMO scroller (mutuamente excluyentes por scroller).
                if let Some(scroller) = tree.autoscroll_scroller() {
                    self.cancel_scroll_fling_for(scroller);
                }
                outcome
            }
            // macOS entra sin CursorMoved previo tras re-enfocar: con la
            // posición ya conocida el hover se recalcula igual.
            WindowEvent::CursorEntered { .. } => self.update_hover(tree, viewport),
            WindowEvent::CursorLeft { .. } => self.handle_cursor_left(tree),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.handle_press(tree, viewport, now),
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.handle_release(tree, viewport),
            // Right click de macOS (W5b): despacha el menú contextual del
            // ancestro más cercano con handler, SIN tocar foco, caret,
            // selección, hover, pressed ni drag. En producción solo macOS
            // compila esta rama; en tests se compila en cualquier host para
            // poder ejercitarla (el resto de OS conserva la rama genérica de
            // abajo). El release de Right sigue siendo no-op.
            #[cfg(any(target_os = "macos", test))]
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => self.handle_context_menu_press(tree, viewport),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => {
                // Cualquier press de ratón (incluido no-Left) toma el control
                // y cancela el momentum táctil.
                self.cancel_scroll_fling();
                InputOutcome::NOTHING
            }
            // Cualquier otro botón (o Right fuera de macOS): no-op histórico.
            // El release tampoco cancela (el press ya lo hizo).
            WindowEvent::MouseInput { .. } => InputOutcome::NOTHING,
            WindowEvent::MouseWheel { delta, .. } => {
                self.handle_wheel(tree, viewport, *delta, scale_factor)
            }
            WindowEvent::PinchGesture { delta, phase, .. } => {
                self.handle_native_pinch(tree, viewport, *delta, *phase)
            }
            WindowEvent::DoubleTapGesture { .. } => self.handle_native_double_tap(tree, viewport),
            // Fase 5 (Android): touch → máquina táctil. En desktop macOS el
            // evento jamás llega (el backend no lo emite); la máquina es
            // cfg-agnostic y 100% testeable en CPU como el resto.
            WindowEvent::Touch(touch) => {
                self.handle_touch(tree, viewport, touch, scale_factor, now)
            }
            // Teclado v1: se traduce el `KeyEvent` a semántica del motor y se
            // enruta al widget ENFOCADO del árbol. Los handlers de tecla
            // pueden mutar la UI → repaint solo si alguno lo manejó.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => match self.keyboard.key_info(event) {
                Some(info) => {
                    let pre_dispatch = crate::keyboard::PreDispatchKeyInfo {
                        key: info,
                        physical_key: event.physical_key,
                    };
                    InputOutcome {
                        repaint: tree.invoke_pre_dispatch_key(&pre_dispatch)
                            || crate::keyboard::route_key(tree, &info),
                        cursor_changed: false,
                    }
                }
                None => InputOutcome::NOTHING,
            },
            // Eventos sintéticos (repeticiones/inyecciones del backend, p. ej.
            // macOS re-emitiendo al re-enfocar): no son input del usuario.
            WindowEvent::KeyboardInput { .. } => InputOutcome::NOTHING,
            // Modificadores: se guardan para adjuntarlos al próximo
            // `KeyInfo`. No cambian el frame → sin repaint.
            WindowEvent::ModifiersChanged(m) => {
                self.keyboard
                    .set_modifiers(KeyModifiers::from_winit(m.state()));
                InputOutcome::NOTHING
            }
            _ => InputOutcome::NOTHING,
        }
    }

    /// Recalcula el hover con la última posición conocida; en cambio de
    /// objetivo RESUELTO dispara leave (anterior) ANTES que enter (nuevo) y
    /// decide el icono de cursor según la interactividad del hit crudo.
    ///
    /// **Dominio resuelto (bubbling v1)**: el estado `hover` y los handlers
    /// viven en el objetivo de DISPATCH
    /// ([`WidgetTree::hover_ancestor_or_self`], o el hit crudo si ningún
    /// ancestro tiene handler). Entrar al label de un botón dispara el enter
    /// del contenedor UNA vez y moverse label↔padding dentro del mismo botón
    /// no genera churn. El cursor visual sí se decide con el hit CRUDO (ver
    /// abajo): el label de un botón clicable gana `Pointer` aunque no tenga
    /// handler propio.
    fn update_hover(&mut self, tree: &mut WidgetTree, viewport: [f32; 2]) -> InputOutcome {
        let Some(cursor) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        let raw = hit_test(tree, viewport, cursor);
        // Resolución al ancestro con handler de hover; `None` del contrato
        // (id obsoleto / sin handler en la cadena) cae al hit crudo.
        let target = raw.map(|id| tree.hover_ancestor_or_self(id).unwrap_or(id));
        if target == self.hover {
            return InputOutcome::NOTHING;
        }

        // Orden DOM estándar: leave(A) ANTES que enter(B). Si un handler (o
        // la app) removió widgets por el camino, los ids obsoletos se
        // descartan SIN invocar (invocar sería un pánico garantizado).
        let previous = self.hover.take();
        if let Some(old) = previous.filter(|old| tree.contains(*old)) {
            tree.invoke_on_hover_leave(old);
        }
        let target = target.filter(|new| tree.contains(*new));
        self.hover = target;
        if let Some(new) = target {
            tree.invoke_on_hover_enter(new);
        }

        // Cursor visual SOLO sobre interactivo RESUELTO (mismo dominio que
        // el click): `Pointer` si el hit crudo o un ancestro tiene handler
        // de click, o si hay un scrolleable en su cadena (el sidebar
        // scrolleable conserva el pointer de hoy y el label del botón lo
        // GANA). Solo se reporta el CAMBIO.
        //
        // El handler de enter pudo REMOVER el objetivo (widget que se borra
        // al entrar): re-verificar que el hit crudo siga VIVO antes de
        // consultar la cadena — un id muerto aquí era un pánico garantizado
        // (H11).
        let icon = match raw.filter(|id| tree.contains(*id)) {
            Some(id)
                if tree.click_ancestor_or_self(id).is_some()
                    || nearest_scrollable(tree, id).is_some() =>
            {
                CursorIcon::Pointer
            }
            _ => CursorIcon::Default,
        };
        let cursor_changed = icon != self.cursor_icon;
        self.cursor_icon = icon;
        InputOutcome {
            repaint: true,
            cursor_changed,
        }
    }

    /// Limpia el hover (el cursor salió de la ventana): leave del objetivo
    /// anterior y cursor a `Default`.
    fn clear_hover(&mut self, tree: &mut WidgetTree) -> InputOutcome {
        let Some(old) = self.hover.take() else {
            return InputOutcome::NOTHING;
        };
        if tree.contains(old) {
            tree.invoke_on_hover_leave(old);
        }
        let cursor_changed = self.cursor_icon != CursorIcon::Default;
        self.cursor_icon = CursorIcon::Default;
        InputOutcome {
            repaint: true,
            cursor_changed,
        }
    }

    /// CursorLeft (el cursor salió de la ventana) con drag de ratón en curso:
    /// COMMIT del gesto (decisión v1) — winit NO entrega release fuera de la
    /// ventana, así que un drag activo se cierra con `Ended` en la última
    /// posición conocida antes que quedar colgado para siempre; el click del
    /// ciclo (ya suprimido) se limpia por las dudas. Un drag pendiente que
    /// nunca superó el slop solo se descarta (sin release no hay click). Con
    /// o sin drag, el hover se limpia como siempre.
    fn handle_cursor_left(&mut self, tree: &mut WidgetTree) -> InputOutcome {
        let mut outcome = InputOutcome::NOTHING;
        // N2: salir de la ventana termina también el arrastre del thumb.
        if self.finish_indicator_drag(tree) {
            outcome.repaint = true;
        }
        if let Some(state) = self.drag_state.take()
            && state.started
        {
            self.click_target = None;
            let cursor = self.cursor.unwrap_or(state.last);
            if tree.contains(state.widget) {
                let info = DragInfo {
                    phase: DragPhase::Ended,
                    position: cursor,
                    delta: delta_between(state.last, cursor),
                    total: delta_between(state.start, cursor),
                    modifiers: self.keyboard.modifiers(),
                };
                tree.invoke_on_drag(state.widget, &info);
                outcome.repaint = true;
            }
        }
        // Limpieza de hover existente (leave del objetivo anterior).
        let hover = self.clear_hover(tree);
        outcome.repaint = outcome.repaint || hover.repaint;
        outcome.cursor_changed = hover.cursor_changed;
        outcome
    }

    /// Press del botón izquierdo: fija `pressed` (hit CRUDO), el objetivo
    /// RESUELTO del click (`click_target`) y el FOCUS (click-to-focus). El
    /// foco se escribe en el ÁRBOL ([`WidgetTree::set_focus`]), que es su
    /// dueño, y sigue al hit CRUDO — NO al resuelto: los `TextField` dependen
    /// de enfocarse al pulsar su propio texto.
    ///
    /// **Elegibilidad de foco** (M-06): el hit crudo solo recibe el foco si su
    /// [`FocusPolicy::pointer`](crate::tree::FocusPolicy::pointer) lo permite
    /// (los nodos nuevos usan
    /// [`FocusPolicy::NONE`](crate::tree::FocusPolicy::NONE)); si no, se sube
    /// al ANCESTRO enfocable por puntero más cercano
    /// ([`focus_ancestor_or_self`]). Si ninguno de su cadena acepta foco se
    /// aplica la regla de blur de fondo de abajo (el click sigue
    /// despachándose con normalidad: elegibilidad ≠ interactividad). Un press
    /// SIN objetivo (fuera de la viewport / vacío) limpia el foco. El cambio
    /// de foco en sí no pinta indicador; el blur puede cambiar la UI y
    /// entonces se reporta `repaint`.
    ///
    /// **CAMBIO DE CONTRATO M-06 (ratón):** si el objetivo no tiene ancestro
    /// enfocable pero es fondo inerte ([`is_background_target`]: sin ancestro
    /// clicable/arrastrable ni captura de drag), el press limpia el foco con
    /// [`WidgetTree::set_focus`]`(None)` — la MISMA regla que el tap táctil
    /// ([`InputState::handle_touch`]), que dispara los `blur` existentes.
    /// Un control clicable/arrastrable no enfocable conserva el foco actual.
    ///
    /// Con posición de cursor desconocida (press antes del primer
    /// `CursorMoved`) el evento se ignora: no hay forma honesta de
    /// hit-testear.
    ///
    /// Drag v1 (Fase 9): al terminar el flujo existente se resuelve la
    /// CAPTURA de drag — el ancestro más cercano con handler `on_drag`
    /// ([`WidgetTree::drag_ancestor_or_self`]; el scrolleable NO cuenta).
    /// Sin handler en la cadena no hay drag en este ciclo y el click sigue
    /// su curso normal.
    ///
    /// N2: ANTES de foco/click/drag/blur se resuelve el thumb del indicador
    /// NATIVO (cadena hit→raíz, el más interno gana). Un press en el thumb se
    /// consume y solo inicia su arrastre.
    fn handle_press(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        now: Instant,
    ) -> InputOutcome {
        // Un press de ratón cancela el momentum táctil antes de decidir nada.
        self.cancel_scroll_fling();
        // N2: un press nuevo cancela el arrastre del thumb anterior, haya o no
        // un thumb nuevo bajo el cursor.
        let indicator_cancelled = self.finish_indicator_drag(tree);
        let Some(cursor) = self.cursor else {
            return InputOutcome {
                repaint: indicator_cancelled,
                cursor_changed: false,
            };
        };
        let target = hit_test(tree, viewport, cursor);
        // N2: el thumb del indicador NATIVO (hit CRUDO ascendiendo a la raíz,
        // el más interno gana) CONSUME el press ANTES de foco/click/drag/blur.
        if let Some(raw) = target
            && let Some((scroller, axis)) = indicator_drag_target(tree, raw, cursor)
        {
            self.begin_indicator_drag(tree, scroller, axis, cursor, None);
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        }
        // R2: press en el CARRIL fuera del thumb → saltar el centro del thumb
        // al punto y continuar como arrastre hasta soltar. Se resuelve desde
        // el mismo hit crudo/ancestros que el thumb; el thumb ya ganó arriba.
        if let Some(raw) = target
            && let Some((scroller, axis)) = indicator_track_target(tree, raw, cursor)
            && jump_indicator_thumb(tree, scroller, axis, cursor)
        {
            // El salto puede disparar `on_scroll` y mutar/remover el árbol:
            // solo se captura el drag si el scroller sigue vivo.
            if tree.contains(scroller) {
                self.begin_indicator_drag(tree, scroller, axis, cursor, None);
            }
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        }
        self.pressed = target;
        // Bubbling v1: el click se despacha al ancestro con handler; sin
        // ninguno en la cadena, al propio hit crudo (no-op al invocar).
        self.click_target = target.map(|id| tree.click_ancestor_or_self(id).unwrap_or(id));
        // Multi-click de ratón (estilo NSEvent.clickCount): se cuenta al
        // PRESIONAR contra el press anterior. Mismo objetivo resuelto,
        // dentro de la ventana temporal y del slop; cualquier otra cosa
        // reinicia a 1.
        self.mouse_click = Some(self.next_mouse_click(cursor, now, tree.layout_generation()));
        let mut repaint = false;
        match target {
            Some(id) => {
                // Click-to-focus ELEGIBLE: hit enfocable o su ancestro más
                // cercano; sin ninguno, el blur de fondo (M-06 ratón) limpia
                // el foco si el objetivo es inerte, y un control
                // clicable/arrastrable lo conserva.
                if let Some(focus) = focus_ancestor_or_self(tree, id) {
                    tree.set_focus_with_reason(Some(focus), FocusReason::Pointer);
                } else if is_background_target(tree, id) && tree.focused().is_some() {
                    tree.set_focus(None);
                    repaint = true;
                }
            }
            // Press en vacío: el foco se limpia (comportamiento previo).
            None => tree.set_focus(None),
        }
        // Captura de drag en el widget presionado (o su ancestro con
        // `on_drag`): origen del slop y del `total` del gesto.
        self.drag_state = target
            .and_then(|id| tree.drag_ancestor_or_self(id))
            .map(|widget| DragState {
                widget,
                start: cursor,
                last: cursor,
                started: false,
            });
        InputOutcome {
            repaint: repaint || indicator_cancelled,
            cursor_changed: false,
        }
    }

    /// Inicia el arrastre del thumb (N2): captura scroller/eje y offset
    /// inicial, marca el color activo en el árbol y consume el press (sin
    /// foco, click, drag de widgets ni blur de fondo).
    fn begin_indicator_drag(
        &mut self,
        tree: &mut WidgetTree,
        scroller: WidgetId,
        axis: usize,
        cursor: [f32; 2],
        touch_id: Option<u64>,
    ) {
        tree.cancel_smooth_scroll(scroller);
        let start_offset = tree.scroll_offset(scroller)[axis];
        self.indicator_drag = Some(IndicatorDrag {
            scroller,
            axis,
            start_pointer: cursor,
            start_offset,
            touch_id,
        });
        tree.set_scroll_indicator_drag(Some((scroller, axis)));
        self.pressed = None;
        self.click_target = None;
        self.mouse_click = None;
        self.drag_state = None;
    }

    /// Termina el arrastre del thumb si lo hay y restaura el color normal.
    /// Devuelve `true` solo si había uno activo.
    fn finish_indicator_drag(&mut self, tree: &mut WidgetTree) -> bool {
        let Some(drag) = self.indicator_drag.take() else {
            return false;
        };
        tree.set_scroll_indicator_drag(None);
        // Fin del drag del thumb: CSS Scroll Snap ajusta al punto más cercano.
        let _ = tree.start_scroll_snap(drag.scroller, [0.0; 2]);
        true
    }

    /// Traduce el movimiento del cursor durante un arrastre de thumb a un
    /// offset del eje: `start_offset + delta · max_offset / (pista − thumb)`.
    /// Recalcula la geometría de N1; si el nodo murió/desconectó o el thumb
    /// desapareció, cierra el arrastre. División protegida (`travel <= 0` ⇒
    /// sin movimiento).
    fn handle_indicator_drag_move(&mut self, tree: &mut WidgetTree) -> InputOutcome {
        let Some(cursor) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        let Some(drag) = self.indicator_drag else {
            return InputOutcome::NOTHING;
        };
        if !reachable_from_root(tree, drag.scroller) {
            self.finish_indicator_drag(tree);
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        }
        let thumbs = tree.scroll_indicator_thumbs(drag.scroller);
        let Some(rect) = thumbs[drag.axis] else {
            self.finish_indicator_drag(tree);
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        };
        let Some(track) = tree.scroll_indicator_track_len(drag.scroller, drag.axis) else {
            // Sin track ya no hay geometría válida para el gesto: finalizarlo
            // en vez de dejar el drag de indicador colgado.
            self.finish_indicator_drag(tree);
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        };
        let thumb_len = if drag.axis == 0 { rect[2] } else { rect[3] };
        let travel = track - thumb_len;
        let max_offset = tree.scroll_max(drag.scroller)[drag.axis];
        if !travel.is_finite() || travel <= 0.0 || !max_offset.is_finite() || max_offset <= 0.0 {
            return InputOutcome::NOTHING;
        }
        // El delta se mide en el espacio LOCAL del scroller: un nodo rotado o
        // trasladado no debe cambiar la sensibilidad del arrastre.
        let (Some(current_local), Some(start_local)) = (
            local_point(tree, drag.scroller, cursor),
            local_point(tree, drag.scroller, drag.start_pointer),
        ) else {
            return InputOutcome::NOTHING;
        };
        let delta = current_local[drag.axis] - start_local[drag.axis];
        let offset = drag.start_offset + delta * max_offset / travel;
        if !offset.is_finite() {
            return InputOutcome::NOTHING;
        }
        let current = tree.scroll_offset(drag.scroller);
        let (x, y) = if drag.axis == 0 {
            (offset, current[1])
        } else {
            (current[0], offset)
        };
        tree.cancel_smooth_scroll(drag.scroller);
        let result = tree.scroll_to_immediate(drag.scroller, x, y);
        let applied = if drag.axis == 0 {
            result.applied[0]
        } else {
            result.applied[1]
        };
        InputOutcome {
            repaint: applied != 0.0,
            cursor_changed: false,
        }
    }

    /// Press del botón derecho en macOS (W5b): dispara el handler de menú
    /// contextual del ancestro más cercano al hit crudo, UNA vez, con la
    /// posición LÓGICA del cursor.
    ///
    /// * Cancela el momentum táctil como cualquier press de ratón (contrato
    ///   existente), pero NO toca `pressed`/`click_target`/hover/foco/drag:
    ///   el right click es un canal separado del click izquierdo.
    /// * Sin posición de cursor conocida, sin hit o sin handler en la cadena
    ///   es no-op (`InputOutcome::NOTHING`, sin repaint).
    /// * `repaint` solo es `true` si un handler se invocó de verdad (el árbol
    ///   hace take → callback → restore y un id muerto no se invoca).
    /// * El handler puede remover su widget (o cualquier otro) durante la
    ///   llamada: el restore de `tree.rs` solo ocurre si el objetivo sigue
    ///   vivo, así que un segundo press vuelve a resolver contra el árbol
    ///   actual sin pánicos por ids obsoletos.
    ///
    /// En builds de producción esta ruta solo existe en macOS; los demás
    /// sistemas conservan el no-op histórico para botones ≠ Left.
    #[cfg(any(target_os = "macos", test))]
    fn handle_context_menu_press(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
    ) -> InputOutcome {
        // Mismo contrato que el resto de presses: toman el control del
        // scroll y cancelan el fling táctil (no repinta por sí solo).
        self.cancel_scroll_fling();
        let Some(cursor) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        let Some(raw) = hit_test(tree, viewport, cursor) else {
            return InputOutcome::NOTHING;
        };
        let Some(target) = tree.context_menu_ancestor_or_self(raw) else {
            return InputOutcome::NOTHING;
        };
        let invoked = tree.try_invoke_on_context_menu(target, cursor);
        InputOutcome {
            repaint: invoked,
            cursor_changed: false,
        }
    }

    /// Movimiento del cursor con captura de drag (Fase 9): la máquina que
    /// generaliza el slop del touch al ratón. Sin captura (o sin botón: la
    /// captura muere con el release) es no-op — el hover ya corrió aparte.
    ///
    /// * Pendiente (`!started`): el primer movimiento cuya distancia al
    ///   punto de press supera [`DRAG_SLOP_PX`](crate::drag::DRAG_SLOP_PX)
    ///   dispara `Started` (delta/total en cero) y SUPRIME el click del
    ///   ciclo (`click_target = None`): el release ya no disparará
    ///   `on_click`.
    /// * Activo (`started`): cada movimiento dispara `Moved` con el delta
    ///   DESDE EL ÚLTIMO evento y el total desde el inicio; la posición se
    ///   guarda como próxima referencia del delta.
    ///
    /// Si el widget capturado fue removido entre eventos el drag se aborta
    /// SIN invocar nada (contrato H9: jamás invocar ids obsoletos).
    fn handle_drag_move(&mut self, tree: &mut WidgetTree) -> InputOutcome {
        let Some(cursor) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        if self
            .drag_state
            .as_ref()
            .is_some_and(|state| !tree.contains(state.widget))
        {
            // El widget capturado murió por el camino (otro handler lo
            // removió): drag abortado, sin más eventos.
            self.drag_state = None;
            return InputOutcome::NOTHING;
        }
        let Some(state) = self.drag_state.as_mut() else {
            return InputOutcome::NOTHING;
        };
        if !state.started {
            if !exceeds_slop(state.start, cursor) {
                return InputOutcome::NOTHING;
            }
            state.started = true;
            // Un drag real rompe la secuencia de multi-click: el próximo
            // press vuelve a contar desde 1.
            self.mouse_click = None;
            // Drag activo SUPRIME el click de este ciclo: el release solo
            // cerrará el gesto (Ended), nunca disparará on_click.
            self.click_target = None;
            let info = DragInfo {
                phase: DragPhase::Started,
                position: cursor,
                delta: [0.0, 0.0],
                total: [0.0, 0.0],
                modifiers: self.keyboard.modifiers(),
            };
            // El Started fija la referencia del delta incremental: los
            // Moved/Ended posteriores miden desde AQUÍ, no desde el drift
            // pre-slop (espejo de la rama Moved de abajo).
            tree.invoke_on_drag(state.widget, &info);
            state.last = cursor;
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        }
        let info = DragInfo {
            phase: DragPhase::Moved,
            position: cursor,
            delta: delta_between(state.last, cursor),
            total: delta_between(state.start, cursor),
            modifiers: self.keyboard.modifiers(),
        };
        tree.invoke_on_drag(state.widget, &info);
        state.last = cursor;
        InputOutcome {
            repaint: true,
            cursor_changed: false,
        }
    }

    /// Release del botón izquierdo: dispara el handler `on_click` UNA vez si
    /// el cursor RESUELVE al MISMO objetivo que se presionó. Press en A +
    /// release en B (o fuera) = sin click (el `pressed` se limpia igual).
    ///
    /// Sobre el MISMO objetivo y en este orden: primero `on_click` clásico y
    /// después `on_click_at` con el cursor en px LÓGICOS de ventana (si el
    /// widget tiene ambos handlers, ambos corren; ver
    /// [`WidgetTree::invoke_on_click_at`]).
    ///
    /// La comparación vive en el dominio RESUELTO (bubbling v1): press sobre
    /// el label del botón A + release sobre su padding resuelven ambos al
    /// contenedor A → SÍ dispara; press en A / release en B siguen siendo
    /// objetivos distintos → no dispara, igual que con los raws.
    ///
    /// Drag v1 (Fase 9): con drag ACTIVO el release dispara `Ended` (delta
    /// desde el último evento, total desde el inicio) y NO despacha click
    /// (lo suprimió el `Started`; se limpia `click_target` por las dudas).
    /// Un drag que nunca superó el slop era un click normal: se limpia su
    /// estado y el flujo EXISTENTE sigue tal cual.
    fn handle_release(&mut self, tree: &mut WidgetTree, viewport: [f32; 2]) -> InputOutcome {
        // N2: el release cierra el arrastre del thumb y NO despacha click.
        if self.finish_indicator_drag(tree) {
            self.pressed = None;
            self.click_target = None;
            return InputOutcome {
                repaint: true,
                cursor_changed: false,
            };
        }
        // Un dedo simultáneo comparte y limpia `pressed`: aun así el botón
        // soltado cierra el arrastre del ratón.
        if self.pressed.take().is_none() && self.drag_state.is_none() {
            self.click_target = None;
            return InputOutcome::NOTHING;
        }
        // Drag v1 (Fase 9): el release CIERRA el drag (si lo hay).
        if let Some(state) = self.drag_state.take()
            && state.started
        {
            self.click_target = None;
            let cursor = self.cursor.unwrap_or(state.last);
            if tree.contains(state.widget) {
                let info = DragInfo {
                    phase: DragPhase::Ended,
                    position: cursor,
                    delta: delta_between(state.last, cursor),
                    total: delta_between(state.start, cursor),
                    modifiers: self.keyboard.modifiers(),
                };
                tree.invoke_on_drag(state.widget, &info);
                return InputOutcome {
                    repaint: true,
                    cursor_changed: false,
                };
            }
            // Widget capturado muerto: Ended sin destinatario; el
            // estado ya quedó limpio y el click sigue suprimido.
            return InputOutcome::NOTHING;
        }
        // NUNCA superó el slop: era un click normal — cae al flujo
        // existente de abajo con `click_target` intacto.
        let Some(click_target) = self.click_target.take() else {
            return InputOutcome::NOTHING;
        };
        let Some(cursor) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        let Some(release_raw) = hit_test(tree, viewport, cursor) else {
            return InputOutcome::NOTHING;
        };
        let resolved_release = tree
            .click_ancestor_or_self(release_raw)
            .unwrap_or(release_raw);
        // `contains` es defensa extra: un `click_target` removido entre
        // eventos no puede invocarse (pánico por id obsoleto), aunque la
        // resolución del árbol vivo ya no podría devolverlo.
        // La captura del press prevalece sobre un hit-test que cambió por
        // reflow mientras el puntero permaneció esencialmente quieto (p. ej.
        // el resize/insets al ocultar el IME). No se convierte en captura
        // incondicional: un desplazamiento real del dedo fuera del slop táctil
        // conserva la cancelación press-A/release-B.
        let layout_shift_kept_pointer_stationary = self.mouse_click.is_some_and(|press| {
            press.target == Some(click_target)
                && press.layout_generation != tree.layout_generation()
                && point_distance(press.position, cursor) <= TOUCH_TAP_MAX_DISTANCE
        });
        if (resolved_release == click_target || layout_shift_kept_pointer_stationary)
            && tree.contains(click_target)
            // La excepción por reflow no alcanza a un control que se ocultó.
            && !tree.is_display_hidden(click_target)
        {
            // Orden documentado: el handler clásico PRIMERO y el de posición
            // después, ambos sobre el MISMO objetivo resuelto. Si solo existe
            // uno, el otro es un no-op.
            // El conteo de multi-click solo es observable DURANTE estos
            // despachos: se fija antes y se restaura a 1 después.
            let click_count = self.mouse_click.map_or(1, |state| state.count);
            tree.set_pointer_click_count(click_count);
            tree.invoke_on_click(click_target);
            // Click con POSICIÓN: el punto es la posición LÓGICA del cursor
            // (la misma que ya usó el hit-test), no la física del evento.
            tree.invoke_on_click_at(click_target, cursor);
            tree.set_pointer_click_count(1);
            // Los handlers pueden mutar la UI (contador, highlight): repintar.
            InputOutcome {
                repaint: true,
                cursor_changed: false,
            }
        } else {
            InputOutcome::NOTHING
        }
    }

    /// Rueda: routing POR EJE y ENCADENADO sobre el objetivo del hit-test
    /// (1E D5). Cada eje del delta recorre la cadena hit→raíz y aplica a cada
    /// scroller lo que su rango permite; el remanente sigue al siguiente
    /// ancestro con capacidad EN ESA DIRECCIÓN. Se saltan los que están en su
    /// tope o no desbordan el eje. Nunca se aplica dos veces el mismo delta y
    /// los ejes son INDEPENDIENTES (pueden consumir contenedores distintos:
    /// timeline horizontal dentro de una app vertical). Un eje sin ningún
    /// contenedor que pueda consumirlo se descarta, sin bloquear al otro.
    ///
    /// **CAMBIO DE CONTRATO:** reemplaza el "sin cascada" de la v1 (ver
    /// `docs/phase-01/1e-scroll-architecture.md` §5). El pan táctil conserva
    /// su latch por gesto y NO encadena.
    ///
    /// * `LineDelta(x, y)`: y>0 = scroll hacia ARRIBA (el contenido baja, el
    ///   offset disminuye), multiplicado por [`WHEEL_LINE_HEIGHT`].
    /// * `PixelDelta`: px FÍSICOS → lógicos con el scale factor (misma
    ///   convención de signo).
    ///
    /// Si el clamp absorbe el delta entero (todos los scrollers ya estaban en
    /// el tope) no hay nada nuevo que pintar: `repaint: false`.
    fn handle_wheel(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        delta: MouseScrollDelta,
        scale_factor: f64,
    ) -> InputOutcome {
        // Rueda (líneas o píxeles) cancela el fling táctil: el usuario tomó el
        // control del scroll. No se cancela el tracker del dedo (la rueda no
        // pertenece al gesto táctil).
        self.cancel_scroll_fling();
        let Some(cursor) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        let Some(target) = hit_test(tree, viewport, cursor) else {
            return InputOutcome::NOTHING;
        };

        let scale = if scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (
                f64::from(x) * f64::from(WHEEL_LINE_HEIGHT),
                f64::from(y) * f64::from(WHEEL_LINE_HEIGHT),
            ),
            MouseScrollDelta::PixelDelta(position) => (position.x / scale, position.y / scale),
        };
        // `scroll_by` recibe el delta del OFFSET: offset − delta de rueda.
        let mut repaint = false;
        if dx != 0.0 {
            repaint |= wheel_scroll_chain_axis(tree, target, 0, -(dx as f32));
        }
        if dy != 0.0 {
            repaint |= wheel_scroll_chain_axis(tree, target, 1, -(dy as f32));
        }
        InputOutcome {
            repaint,
            cursor_changed: false,
        }
    }

    /// Cancela las capturas táctiles nuevas (drag táctil y long press) con
    /// `Cancelled` SOLO si ya habían empezado (un gesto que nunca superó su
    /// umbral no emite fases, igual que el drag de ratón). Devuelve si algo
    /// repintable ocurrió. Revalida `contains` antes de invocar y después,
    /// sin retener préstamos. Un drag táctil presente (haya empezado o no)
    /// registra su cierre en [`Self::touch_capture_end`] con
    /// `cancelled = true` antes de limpiarse.
    fn cancel_touch_captures(&mut self, tree: &mut WidgetTree, dispatch: bool) -> bool {
        let mut repaint = false;
        // Cualquier cancelación (sistema, segundo dedo, pérdida de foco o
        // `cancel_touch_gestures`) invalida la pareja de doble tap: nunca se
        // empareja una secuencia que pasó por una captura cancelada.
        self.double_tap_pending = None;
        if let Some(state) = self.touch_long_press.take()
            && state.activated
        {
            // Ambos ids deben seguir vivos: el target CRUDO va en la info y
            // despachar Cancelled con un id obsoleto sería una violación del
            // contrato (aunque el widget con handler siga vivo).
            let alive = tree.contains(state.widget) && tree.contains(state.target);
            if dispatch && alive {
                let info = LongPressInfo {
                    phase: LongPressPhase::Cancelled,
                    position: state.last,
                    target: state.target,
                };
                tree.invoke_on_long_press(state.widget, &info);
                repaint = true;
            } else {
                repaint = alive;
            }
        }
        if let Some(state) = self.touch_drag_state.take() {
            // El cierre se registra ANTES de limpiar y aunque la captura no
            // haya superado el slop: la app necesita saber que existió y se
            // canceló para poder bombear su frame.
            let alive = tree.contains(state.widget) && tree.contains(state.target);
            self.record_touch_capture_end(state, true);
            if state.started {
                // Igual que el long press: el target crudo del gesto viaja en
                // el estado interno y no se despacha si ya está muerto.
                if dispatch && alive {
                    let info = DragInfo {
                        phase: DragPhase::Cancelled,
                        position: state.last,
                        delta: [0.0, 0.0],
                        total: delta_between(state.start, state.last),
                        modifiers: self.keyboard.modifiers(),
                    };
                    tree.invoke_on_touch_drag(state.widget, &info);
                }
                repaint = repaint || alive;
            }
        }
        repaint
    }

    /// Genera el serial del siguiente gesto de long press.
    ///
    /// Monotónico y nunca 0: `wrapping_add(1)` (misma convención del serial
    /// de IME del árbol) saltando el 0 al envolver, para que `None`/0 sigan
    /// significando "sin serial" y un desbordamiento no reutilice el valor
    /// reservado. Se asigna UNA vez por captura, no por fase.
    fn next_long_press_serial(&mut self) -> u64 {
        self.long_press_serial_seq = self.long_press_serial_seq.wrapping_add(1);
        if self.long_press_serial_seq == 0 {
            self.long_press_serial_seq = 1;
        }
        self.long_press_serial_seq
    }

    /// Genera el serial del siguiente gesto de drag táctil.
    ///
    /// Monotónico y nunca 0, misma convención que
    /// [`Self::next_long_press_serial`]: `wrapping_add(1)` saltando el 0 al
    /// envolver. Se asigna UNA vez por captura, no por fase.
    fn next_touch_drag_serial(&mut self) -> u64 {
        self.touch_drag_serial_seq = self.touch_drag_serial_seq.wrapping_add(1);
        if self.touch_drag_serial_seq == 0 {
            self.touch_drag_serial_seq = 1;
        }
        self.touch_drag_serial_seq
    }

    /// Registra el cierre de una captura `on_touch_drag` en
    /// [`Self::touch_capture_end`] ANTES de que la ruta que cierra limpie su
    /// estado. `cancelled` lo decide cada ruta según la causa real del cierre.
    fn record_touch_capture_end(&mut self, state: TouchDragState, cancelled: bool) {
        self.touch_capture_end = Some(TouchCaptureEnd {
            serial: state.serial,
            widget: state.widget,
            target: state.target,
            started: state.started,
            cancelled,
        });
    }

    /// Registra un tap confirmado o dispara el doble tap si empareja con la
    /// pareja pendiente. Devuelve `true` SOLO cuando el handler corrió.
    ///
    /// Criterios (todos inclusivos en el borde): mismo widget resuelto y vivo,
    /// `Ended`→`Ended` a lo sumo [`DOUBLE_TAP_MAX_DELAY`] y distancia euclídea
    /// entre las posiciones de `Started` a lo sumo [`DOUBLE_TAP_MAX_DISTANCE`].
    /// La ventana temporal falla CERRADA: un `now` anterior al `Ended`
    /// guardado (`checked_duration_since` = `None`) no empareja. Al disparar se
    /// limpia la pareja (un tercer tap abre una nueva); un tap que no empareja
    /// REEMPLAZA el registro. No se comparan `Touch.id`.
    /// Calcula el conteo del press actual a partir del anterior
    /// ([`MouseClickState`]): continuación solo si cae dentro de
    /// [`MOUSE_MULTI_CLICK_INTERVAL`], a ≤ [`MOUSE_MULTI_CLICK_SLOP_PX`] del
    /// press previo y resuelve al MISMO `click_target`; si no, `1`.
    fn next_mouse_click(
        &self,
        position: [f32; 2],
        now: Instant,
        layout_generation: u64,
    ) -> MouseClickState {
        let target = self.click_target;
        if let Some(previous) = self.mouse_click {
            let within_time = now
                .checked_duration_since(previous.at)
                .is_some_and(|elapsed| elapsed <= MOUSE_MULTI_CLICK_INTERVAL);
            let within_slop =
                point_distance(previous.position, position) <= MOUSE_MULTI_CLICK_SLOP_PX;
            if within_time && within_slop && previous.target == target {
                return MouseClickState {
                    count: previous.count.saturating_add(1),
                    at: now,
                    position,
                    target,
                    layout_generation,
                };
            }
        }
        MouseClickState {
            count: 1,
            at: now,
            position,
            target,
            layout_generation,
        }
    }

    fn remember_or_fire_double_tap(
        &mut self,
        tree: &mut WidgetTree,
        handler: WidgetId,
        target: WidgetId,
        start: [f32; 2],
        now: Instant,
    ) -> bool {
        let matches = self.double_tap_pending.is_some_and(|pending| {
            pending.handler == handler
                && tree.contains(pending.handler)
                && now
                    .checked_duration_since(pending.ended)
                    .is_some_and(|elapsed| elapsed <= DOUBLE_TAP_MAX_DELAY)
                && point_distance(pending.start, start) <= DOUBLE_TAP_MAX_DISTANCE
        });
        if matches {
            self.double_tap_pending = None;
            let info = DoubleTapInfo {
                position: start,
                target,
            };
            tree.invoke_on_double_tap(handler, &info);
            true
        } else {
            self.double_tap_pending = Some(DoubleTapPending {
                handler,
                start,
                ended: now,
            });
            false
        }
    }

    /// Resuelve la captura táctil nueva al presionar: el drag táctil opt-in
    /// TIENE PRIORIDAD sobre el long press; si no hay ninguno, no se instala
    /// captura y el gesto conserva pan/tap existentes. Ambos son
    /// independientes del `on_drag` del ratón.
    fn begin_touch_capture(
        &mut self,
        tree: &WidgetTree,
        target: Option<WidgetId>,
        point: [f32; 2],
        now: Instant,
    ) {
        // Un `Touch::Started` de un gesto nuevo invalida la señal del cierre
        // anterior: la app ya dispuso de su frame de pump (la señal persiste
        // hasta aquí o hasta `reset`).
        self.touch_capture_end = None;
        self.touch_drag_state = None;
        self.touch_long_press = None;
        let Some(raw) = target else {
            return;
        };
        if let Some(widget) = tree.touch_drag_ancestor_or_self(raw) {
            let serial = self.next_touch_drag_serial();
            // Una captura de drag táctil invalida cualquier pareja de doble
            // tap: el gesto ya no es un tap candidato.
            self.double_tap_pending = None;
            self.touch_drag_state = Some(TouchDragState {
                widget,
                target: raw,
                start: point,
                last: point,
                started: false,
                serial,
            });
            // La captura explícita suprime el click de su ciclo (también un
            // tap corto sobre el handle): un tirador no debe activar la
            // edición/foco del control que contiene.
            self.click_target = None;
        } else if let Some(widget) = tree.long_press_ancestor_or_self(raw) {
            let serial = self.next_long_press_serial();
            // Una captura de long press PENDIENTE no invalida la pareja: si el
            // dedo se levanta antes del deadline el gesto sigue siendo un tap
            // y dos taps cortos pueden formar un doble tap. La pareja solo se
            // descarta cuando el long press se ACTIVA
            // (`poll_touch_long_press`), no por instalar la captura.
            self.touch_long_press = Some(TouchLongPressState {
                widget,
                target: raw,
                start: point,
                last: point,
                deadline: now + LONG_PRESS_DELAY,
                activated: false,
                serial,
            });
        }
    }

    /// Arma el fling al soltar si el gesto hizo PAN, la última muestra es
    /// reciente y el objetivo crudo sigue vivo. Sustituye cualquier fling
    /// anterior (aunque no llegue a lanzar).
    ///
    /// El routing es el MISMO axis-aware del pan/rueda: cada eje busca su
    /// primer contenedor con overflow REAL y un eje sin contenedor se
    /// descarta. X e Y pueden quedar en contenedores distintos.
    fn launch_scroll_fling(&mut self, tree: &mut WidgetTree, now: Instant) {
        self.scroll_fling = None;
        if !self.touch_panned {
            return;
        }
        let Some(pressed) = self.pressed.filter(|id| tree.contains(*id)) else {
            return;
        };
        let Some(velocity) = self.touch_fling.launch_velocity(now) else {
            return;
        };
        let x = (velocity[0] != 0.0)
            .then(|| nearest_scrollable_for_axis(tree, pressed, 0))
            .flatten()
            .filter(|container| reachable_from_root(tree, *container))
            .map(|container| AxisFling {
                container,
                velocity: velocity[0],
            });
        let y = (velocity[1] != 0.0)
            .then(|| nearest_scrollable_for_axis(tree, pressed, 1))
            .flatten()
            .filter(|container| reachable_from_root(tree, *container))
            .map(|container| AxisFling {
                container,
                velocity: velocity[1],
            });
        if x.is_none() && y.is_none() {
            return;
        }
        // E3: el fling que arranca detiene el autoscroll del mismo scroller.
        if let Some(axis) = x {
            tree.stop_autoscroll_scroller(axis.container);
            tree.cancel_smooth_scroll(axis.container);
            tree.cancel_scroll_snap_pending(axis.container);
        }
        if let Some(axis) = y {
            tree.stop_autoscroll_scroller(axis.container);
            tree.cancel_smooth_scroll(axis.container);
            tree.cancel_scroll_snap_pending(axis.container);
        }
        self.scroll_fling = Some(ScrollFling {
            x,
            y,
            last_tick: now,
            deadline: now + fling::TICK,
        });
    }

    /// Mueve una captura táctil YA instalada (drag táctil o long press
    /// activo). Devuelve `Some(outcome)` cuando la captura consume el gesto
    /// (sin pan y sin click); `None` si no hay captura activa y el flujo
    /// táctil existente debe seguir. Un target muerto cierra la captura en
    /// silencio (nunca ids obsoletos).
    fn advance_touch_capture(
        &mut self,
        tree: &mut WidgetTree,
        point: [f32; 2],
    ) -> Option<InputOutcome> {
        let long_press_active = self.touch_long_press.is_some_and(|state| state.activated);
        if self.touch_drag_state.is_none() && !long_press_active {
            return None;
        }
        let mut repaint = false;

        if let Some(state) = self.touch_drag_state {
            if !tree.contains(state.widget) {
                // El handle murió: se cancela el gesto completo y no se
                // transfiere a pan/click del elemento de debajo. El cierre
                // queda registrado como cancelación antes de limpiar.
                self.record_touch_capture_end(state, true);
                self.touch_drag_state = None;
                self.pressed = None;
                self.click_target = None;
                self.touch_panned = true;
            } else if !state.started {
                if exceeds_slop(state.start, point) {
                    if let Some(current) = self.touch_drag_state.as_mut() {
                        current.started = true;
                    }
                    self.click_target = None;
                    let info = DragInfo {
                        phase: DragPhase::Started,
                        position: point,
                        delta: [0.0, 0.0],
                        total: [0.0, 0.0],
                        modifiers: self.keyboard.modifiers(),
                    };
                    tree.invoke_on_touch_drag(state.widget, &info);
                    repaint = true;
                }
            } else {
                let info = DragInfo {
                    phase: DragPhase::Moved,
                    position: point,
                    delta: delta_between(state.last, point),
                    total: delta_between(state.start, point),
                    modifiers: self.keyboard.modifiers(),
                };
                tree.invoke_on_touch_drag(state.widget, &info);
                repaint = true;
            }
            if let Some(current) = self.touch_drag_state {
                if !tree.contains(current.widget) {
                    // El handler removió su propio widget: el gesto ya no
                    // tiene destinatario y se cierra como cancelación.
                    self.record_touch_capture_end(current, true);
                    self.touch_drag_state = None;
                } else if let Some(current) = self.touch_drag_state.as_mut() {
                    current.last = point;
                }
            }
        }

        if let Some(state) = self.touch_long_press
            && state.activated
        {
            if !tree.contains(state.widget) || !tree.contains(state.target) {
                self.touch_long_press = None;
                self.pressed = None;
                self.click_target = None;
                self.touch_panned = true;
            } else {
                if let Some(current) = self.touch_long_press.as_mut() {
                    current.last = point;
                }
                let info = LongPressInfo {
                    phase: LongPressPhase::Moved,
                    position: point,
                    target: state.target,
                };
                tree.invoke_on_long_press(state.widget, &info);
                repaint = true;
                if let Some(current) = self.touch_long_press
                    && (!tree.contains(current.widget) || !tree.contains(current.target))
                {
                    self.touch_long_press = None;
                }
            }
        }

        Some(InputOutcome {
            repaint,
            cursor_changed: false,
        })
    }

    /// Máquina táctil (Fase 5, Android): traduce `WindowEvent::Touch` a la
    /// MISMA semántica que ratón (hover / click / focus) más **pan de
    /// scroll**. v1 single-touch: un solo dedo por gesto.
    ///
    /// # Ciclo del gesto
    ///
    /// * `Started(id)` — si ya hay un gesto activo el toque se IGNORA (los
    ///   dedos extra no roban el gesto), SALVO que el primero tenga una
    ///   captura S0: entonces la cancela por completo (Cancelled si empezó,
    ///   sin pan/click posterior del primero). Si no: fija el id activo,
    ///   **actualiza el cursor interno** (el hit-test siempre usa
    ///   [`InputState::cursor`]; físico→lógico con el scale factor),
    ///   recalcula el hover (enter si cambió el objetivo) y se comporta
    ///   como un press: `pressed = objetivo` (hit CRUDO, lo consume el pan),
    ///   `click_target = objetivo RESUELTO` (bubbling v1). NO toca el foco:
    ///   el click-to-focus táctil se difiere al `Ended` de un tap confirmado,
    ///   para que un pan sobre un editor no le robe el foco ni abra el
    ///   teclado virtual.
    /// * `Moved(id)` — con id ajeno se ignora. Actualiza cursor y hover, y
    ///   si el widget PRESIONADO (el fijado en `Started`, SIN re-hit-test:
    ///   el pan engancha la cadena donde empezó el toque) está en una cadena
    ///   con contenedor scrolleable hace **PAN** con ROUTING POR EJE (el
    ///   MISMO de la rueda): la componente X del delta va al primer
    ///   scrolleable de la cadena con overflow X
    ///   ([`nearest_scrollable_for_axis`]) y la Y al primero con overflow Y —
    ///   pueden ser contenedores DISTINTOS (una fila horizontal dentro de una
    ///   app vertical), y un eje sin contenedor con recorrido se DESCARTA en
    ///   vez de comerse el gesto clampeado a 0. El signo es el de la rueda:
    ///   arrastrar hacia abajo (dy > 0) DISMINUYE el offset. Sin chaining al
    ///   tocar `scroll_max`. Los deltas se aplican SIEMPRE (un jitter de 3 px
    ///   clampa a cero o mueve 3 px), pero el gesto solo se MARCA como pan
    ///   cuando el desplazamiento total desde el inicio supera
    ///   [`TOUCH_TAP_MAX_DISTANCE`] — así un drift mínimo sobre un item
    ///   scrolleable sigue siendo tap. El `on_scroll` de un eje puede mutar
    ///   la UI (incluido el PRESIONADO o un contenedor): antes de resolver y
    ///   tocar el eje siguiente se revalidan `pressed` y el contenedor, sin
    ///   asumir ids cacheados. Sin scrolleable con overflow en ningún eje
    ///   solo hay hover update (nada queda "medio pulsado" para el release).
    /// * `Ended(id)` — con id ajeno se ignora. Si el gesto NO superó el
    ///   slop ni hizo pan → **CLICK** sobre el objetivo RESUELTO del press
    ///   (`click_target`, bubbling v1), UNA vez (a diferencia del ratón, NO
    ///   re-hit-testea la posición final: por construcción el dedo acaba a
    ///   ≤ slop del punto de partida, y el objetivo del tap es donde se
    ///   PRESIONÓ). Ese tap confirmado aplica el click-to-focus ELEGIBLE
    ///   desde el objetivo CRUDO del press (hit enfocable o su ancestro
    ///   enfocable más cercano; sin ninguno, el foco no cambia) ANTES de
    ///   invocar el click: los editores re-piden el IME desde su handler de
    ///   click y [`WidgetTree::request_ime`] exige `focused == ime_active`.
    ///   Si el PROPIO control tocado es el destino del click y es
    ///   scrolleable (p. ej. el viewport de un `TextArea`), su offset se
    ///   ANCLA antes del foco y se restaura si el `on_focus` lo movió: la
    ///   coordenada del tap se traduce contra el viewport que el usuario
    ///   veía, y el click posterior vuelve a autoscrollear con el caret
    ///   NUEVO. Un `on_focus` intencional que desplace un scroller ANCESTRO
    ///   NO se revierte (alcance acotado al control tocado). El autoscroll
    ///   y la restauración pueden disparar `on_scroll`: no hay atomicidad de
    ///   callbacks.
    ///   Además, si el objetivo CRUDO del press era **fondo**
    ///   ([`is_background_target`]: sin ancestro enfocable, clicable ni
    ///   arrastrable) el tap terminado LIMPIA el foco
    ///   ([`WidgetTree::set_focus`]`(None)`), lo que dispara los hooks
    ///   `blur` existentes (p. ej. el IME/teclado virtual se apaga vía
    ///   `set_ime_active` en el blur del editor). Un PAN nunca limpia el
    ///   foco. En cualquier caso el gesto se cierra y el hover se limpia
    ///   (leave): levantar el dedo deja la UI como estaba — sin "puntero
    ///   fantasma".
    /// * **Fling v1** — tras un `Ended` de PAN, si el tracker conserva una
    ///   muestra reciente (≤ 40 ms) y la velocidad por eje supera 80 px/s, se
    ///   arma `ScrollFling` usando el MISMO routing axis-aware y el `pressed`
    ///   vivo. La velocidad del offset es `−` la del dedo. `Ended` NO añade
    ///   una muestra: un dedo detenido > 40 ms no lanza. Tap, microdrag,
    ///   gesto lento y capturas S0 no lanzan. `Cancelled` limpia tracker y
    ///   fling.
    /// * `Cancelled(id)` — limpia gesto/pressed/click_target/hover SIN click
    ///   (el sistema canceló el toque: pérdida de foco, gesto del sistema…).
    ///   El focus NO se toca (un cancel no es tap confirmado; el press de
    ///   ratón solo lo limpia sobre fondo inerte, ver
    ///   [`InputState::handle_press`]).
    ///
    /// # Capturas nuevas opt-in (S0)
    ///
    /// * **Long press** (`on_long_press` en el target o un ancestro): al
    ///   `Started` se arma `now + LONG_PRESS_DELAY`; un `Moved` que supera
    ///   [`TOUCH_TAP_MAX_DISTANCE`] antes del deadline lo cancela en silencio
    ///   y el pan existente sigue igual. Al vencer,
    ///   [`InputState::poll_touch_long_press`] despacha `Started` UNA vez y
    ///   desde ahí el gesto consume Moved/Ended/Cancelled sin pan ni click.
    ///   No cambia el foco ni abre el IME: el consumidor decide.
    /// * **Drag táctil** (`on_touch_drag`, ranura SEPARADA de `on_drag`):
    ///   captura el toque, suprime pan/click/long press y emite
    ///   Started/Moved/Ended/Cancelled con [`DragInfo`]; el ratón conserva su
    ///   `on_drag` sin ampliarse a touch. Tampoco cambia el foco.
    /// * Un segundo dedo NO inicia gesto y cancela estas capturas nuevas para
    ///   evitar una activación/transferencia inadvertida. `Focused(false)` y
    ///   `Suspended` las cancelan desde la app
    ///   ([`InputState::cancel_touch_gestures`]).
    ///
    /// # Doble tap opt-in (W1)
    ///
    /// Cada tap CONFIRMADO resuelve el ancestro (target o superior) con
    /// `on_double_tap`. Si el tap anterior resolvió el MISMO widget vivo y su
    /// `Ended` cae dentro de [`DOUBLE_TAP_MAX_DELAY`] con posiciones de
    /// `Started` a no más de [`DOUBLE_TAP_MAX_DISTANCE`], se invoca el handler
    /// DESPUÉS del click normal del segundo tap y del blur/foco existentes.
    /// Al disparar se limpia la pareja (un tercer tap inicia una nueva) y un
    /// tap no coincidente reemplaza el registro. La pareja se descarta en
    /// reset/cancelación, segundo dedo, pan/scroll/drag táctil, long press
    /// ACTIVADO (una captura pendiente no basta) y cualquier gesto que no sea
    /// tap; los `Touch.id` de gestos secuenciales NO se comparan. Sin handler
    /// no se registra nada y la semántica del tap queda intacta (el ratón no
    /// participa).
    ///
    /// # Límites (v1)
    ///
    /// El click-to-focus táctil se aplica SOLO al tap confirmado (`Ended` sin
    /// pan): un `Started`/`Moved` no cambia el foco, así que un pan sobre un
    /// `TextField`/`TextArea` conserva el foco previo y no mueve el caret.
    /// El blur solo mira el objetivo CRUDO del TAP terminado sin pan.
    ///
    /// # Cursor visual
    ///
    /// El `InputOutcome::cursor_changed` se reporta igual que con ratón;
    /// en Android `Window::set_cursor` es no-op (no hay puntero), así que
    /// la app puede aplicarlo sin `#[cfg]` y sin efecto.
    fn handle_native_pinch(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        delta: f64,
        phase: TouchPhase,
    ) -> InputOutcome {
        let phase = match phase {
            TouchPhase::Started => crate::pinch::PinchPhase::Started,
            TouchPhase::Moved => crate::pinch::PinchPhase::Moved,
            TouchPhase::Ended => crate::pinch::PinchPhase::Ended,
            TouchPhase::Cancelled => crate::pinch::PinchPhase::Cancelled,
        };
        match phase {
            crate::pinch::PinchPhase::Started => {
                let Some(center) = self.cursor else {
                    return InputOutcome::NOTHING;
                };
                let Some(hit) = hit_test(tree, viewport, center) else {
                    return InputOutcome::NOTHING;
                };
                let Some(target) = tree.pinch_ancestor_or_self(hit) else {
                    return InputOutcome::NOTHING;
                };
                self.pinch_native_target = Some(target);
                tree.invoke_on_pinch(
                    target,
                    &crate::pinch::PinchInfo {
                        phase,
                        scale_delta: 1.0,
                        center,
                    },
                );
                InputOutcome {
                    repaint: true,
                    cursor_changed: false,
                }
            }
            crate::pinch::PinchPhase::Moved => {
                let center = self.cursor.unwrap_or([0.0, 0.0]);
                let Some(target) = self
                    .pinch_native_target
                    .filter(|target| tree.contains(*target))
                else {
                    return InputOutcome::NOTHING;
                };
                if !delta.is_finite() {
                    return InputOutcome::NOTHING;
                }
                let scale_delta = (1.0 + delta as f32).clamp(0.1, 10.0);
                tree.invoke_on_pinch(
                    target,
                    &crate::pinch::PinchInfo {
                        phase,
                        scale_delta,
                        center,
                    },
                );
                InputOutcome {
                    repaint: true,
                    cursor_changed: false,
                }
            }
            crate::pinch::PinchPhase::Ended | crate::pinch::PinchPhase::Cancelled => {
                let Some(target) = self.pinch_native_target.take() else {
                    return InputOutcome::NOTHING;
                };
                tree.invoke_on_pinch(
                    target,
                    &crate::pinch::PinchInfo {
                        phase,
                        scale_delta: 1.0,
                        center: self.cursor.unwrap_or([0.0, 0.0]),
                    },
                );
                InputOutcome {
                    repaint: true,
                    cursor_changed: false,
                }
            }
        }
    }

    /// Atiende `smartMagnify` (doble toque de trackpad) con el mismo handler
    /// opt-in que los dos taps táctiles confirmados.
    fn handle_native_double_tap(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
    ) -> InputOutcome {
        let Some(position) = self.cursor else {
            return InputOutcome::NOTHING;
        };
        let Some(target) = hit_test(tree, viewport, position) else {
            return InputOutcome::NOTHING;
        };
        let Some(handler) = tree.double_tap_ancestor_or_self(target) else {
            return InputOutcome::NOTHING;
        };
        tree.invoke_on_double_tap(
            handler,
            &crate::double_tap::DoubleTapInfo { position, target },
        );
        InputOutcome {
            repaint: true,
            cursor_changed: false,
        }
    }

    /// Consume los eventos restantes de una captura pinch Android. Un tercer
    /// contacto se ignora hasta que la pareja reconocida termine.
    fn handle_active_pinch_touch(
        &mut self,
        tree: &mut WidgetTree,
        touch: &Touch,
        point: [f32; 2],
    ) -> Option<InputOutcome> {
        let mut pinch = self.pinch_touch.take()?;
        let is_first = pinch.first_id == touch.id;
        let is_second = pinch.second_id == touch.id;
        if !is_first && !is_second {
            self.pinch_touch = Some(pinch);
            return Some(InputOutcome::NOTHING);
        }

        match touch.phase {
            TouchPhase::Started => {
                self.pinch_touch = Some(pinch);
                Some(InputOutcome::NOTHING)
            }
            TouchPhase::Moved => {
                if is_first {
                    pinch.first = point;
                } else {
                    pinch.second = point;
                }
                let distance = point_distance(pinch.first, pinch.second);
                let scale_delta = if pinch.distance > 0.5 && distance.is_finite() {
                    (distance / pinch.distance).clamp(0.1, 10.0)
                } else {
                    1.0
                };
                pinch.distance = distance;
                let center = midpoint(pinch.first, pinch.second);
                let target = pinch.widget;
                self.pinch_touch = Some(pinch);
                if tree.contains(target) && scale_delta != 1.0 {
                    tree.invoke_on_pinch(
                        target,
                        &crate::pinch::PinchInfo {
                            phase: crate::pinch::PinchPhase::Moved,
                            scale_delta,
                            center,
                        },
                    );
                    Some(InputOutcome {
                        repaint: true,
                        cursor_changed: false,
                    })
                } else {
                    Some(InputOutcome::NOTHING)
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if is_first {
                    pinch.first = point;
                } else {
                    pinch.second = point;
                }
                self.active_touch = None;
                self.touch_start = None;
                self.touch_panned = false;
                self.pressed = None;
                self.click_target = None;
                self.double_tap_pending = None;
                self.touch_fling.reset();
                self.cancel_scroll_fling();
                let phase = if touch.phase == TouchPhase::Ended {
                    crate::pinch::PinchPhase::Ended
                } else {
                    crate::pinch::PinchPhase::Cancelled
                };
                if tree.contains(pinch.widget) {
                    tree.invoke_on_pinch(
                        pinch.widget,
                        &crate::pinch::PinchInfo {
                            phase,
                            scale_delta: 1.0,
                            center: midpoint(pinch.first, pinch.second),
                        },
                    );
                }
                Some(InputOutcome {
                    repaint: true,
                    cursor_changed: false,
                })
            }
        }
    }

    fn begin_pinch_touch(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        first_id: u64,
        first: [f32; 2],
        second_id: u64,
        second: [f32; 2],
    ) -> Option<InputOutcome> {
        let center = midpoint(first, second);
        let hit = hit_test(tree, viewport, center)?;
        let target = tree.pinch_ancestor_or_self(hit)?;

        let mut repaint = self.cancel_touch_captures(tree, true);
        self.cancel_scroll_fling();
        self.touch_fling.reset();
        self.active_touch = None;
        self.touch_start = None;
        self.touch_panned = false;
        self.pressed = None;
        self.click_target = None;
        self.double_tap_pending = None;
        let hover = self.clear_hover(tree);
        repaint |= hover.repaint;
        if !tree.contains(target) || tree.pinch_ancestor_or_self(hit) != Some(target) {
            return Some(InputOutcome {
                repaint,
                cursor_changed: hover.cursor_changed,
            });
        }

        let distance = point_distance(first, second);
        self.pinch_touch = Some(PinchTouchState {
            widget: target,
            first_id,
            second_id,
            first,
            second,
            distance,
        });
        tree.invoke_on_pinch(
            target,
            &crate::pinch::PinchInfo {
                phase: crate::pinch::PinchPhase::Started,
                scale_delta: 1.0,
                center,
            },
        );
        Some(InputOutcome {
            repaint: true,
            cursor_changed: hover.cursor_changed,
        })
    }

    fn handle_touch(
        &mut self,
        tree: &mut WidgetTree,
        viewport: [f32; 2],
        touch: &Touch,
        scale_factor: f64,
        now: Instant,
    ) -> InputOutcome {
        // FÍSICO → LÓGICO: misma convención que CursorMoved.
        let scale = if scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let point = [
            (touch.location.x / scale) as f32,
            (touch.location.y / scale) as f32,
        ];
        if let Some(outcome) = self.handle_active_pinch_touch(tree, touch, point) {
            return outcome;
        }
        match touch.phase {
            TouchPhase::Started => {
                // v1 single-touch: un segundo dedo no inicia gesto. Si el
                // primero tenía una captura nueva (drag táctil/long press),
                // el gesto se CANCELA POR COMPLETO: se despacha Cancelled (si
                // empezó), se descarta pressed/touch_start y el primer dedo
                // deja de estar activo, así sus Moved/Ended posteriores no
                // pueden transferirse a pan ni a click. Sin captura, el dedo
                // ajeno sigue siendo ignorado sin alterar cursor/hover.
                if self.active_touch.is_some() {
                    // Un dedo cuyo gesto se canceló no inicia otro con ayuda
                    // de un segundo dedo.
                    if self.touch_lost && self.pressed.is_none() {
                        return InputOutcome::NOTHING;
                    }
                    if self.active_touch != Some(touch.id)
                        && !self
                            .indicator_drag
                            .is_some_and(|drag| drag.touch_id.is_some())
                        && let (Some(first_id), Some(first_point)) =
                            (self.active_touch, self.cursor)
                        && let Some(outcome) = self.begin_pinch_touch(
                            tree,
                            viewport,
                            first_id,
                            first_point,
                            touch.id,
                            point,
                        )
                    {
                        return outcome;
                    }
                    // Multi-touch del indicador: mientras el dedo dueño
                    // arrastra el thumb/carril, un segundo dedo se IGNORA por
                    // completo (ni cancela ni transfiere el gesto).
                    if self
                        .indicator_drag
                        .is_some_and(|drag| drag.touch_id.is_some())
                    {
                        return InputOutcome::NOTHING;
                    }
                    let had_capture =
                        self.touch_long_press.is_some() || self.touch_drag_state.is_some();
                    let mut repaint = self.cancel_touch_captures(tree, true);
                    let mut cursor_changed = false;
                    if had_capture {
                        self.active_touch = None;
                        self.touch_start = None;
                        self.touch_panned = false;
                        self.pressed = None;
                        self.click_target = None;
                        self.touch_fling.reset();
                        self.cancel_scroll_fling();
                        let hover = self.clear_hover(tree);
                        repaint = repaint || hover.repaint;
                        cursor_changed = hover.cursor_changed;
                    }
                    // Sin captura, un segundo dedo se ignora SIN tocar el
                    // tracker del primero ni un fling (no puede haber un
                    // fling vivo con un gesto activo, pero se conserva la
                    // regla explícita).
                    return InputOutcome {
                        repaint,
                        cursor_changed,
                    };
                }
                self.active_touch = Some(touch.id);
                self.touch_start = Some(point);
                self.touch_panned = false;
                self.touch_lost = false;
                // El táctil no participa del multi-click de ratón: cualquier
                // gesto nuevo invalida la secuencia pendiente (el próximo
                // press de ratón arranca en 1).
                self.mouse_click = None;
                self.cursor = Some(point);
                // Un gesto NUEVO cancela el momentum anterior y arranca su
                // propio tracker con la muestra inicial.
                self.cancel_scroll_fling();
                self.touch_fling.reset();
                self.touch_fling.record(point, now);
                // R1/R2: un dedo sobre el thumb o el carril (zona ampliada)
                // toma el indicador ANTES de hover/press/capturas. Un tap en
                // el carril salta el centro del thumb; desde ahí se arrastra
                // con la MISMA lógica que el ratón. No hay click ni fling y
                // el dedo queda registrado como dueño del gesto.
                if let Some((scroller, axis, is_thumb)) =
                    indicator_touch_target(tree, viewport, point)
                {
                    let moved = is_thumb || jump_indicator_thumb(tree, scroller, axis, point);
                    if moved {
                        if tree.contains(scroller) {
                            self.begin_indicator_drag(tree, scroller, axis, point, Some(touch.id));
                        } else {
                            // El salto removió el scroller: el gesto se
                            // consume igualmente y no queda activo.
                            self.active_touch = None;
                            self.touch_start = None;
                            self.touch_panned = false;
                        }
                        self.touch_fling.reset();
                        // Un arrastre de barra no es un tap: invalida una
                        // posible pareja de doble tap pendiente.
                        self.double_tap_pending = None;
                        return InputOutcome {
                            repaint: true,
                            cursor_changed: false,
                        };
                    }
                }
                // Hover enter (si el objetivo cambió) + press. El FOCO se
                // DIFIERE al `Ended` de un tap confirmado: bajar el dedo
                // sobre un editor no debe abrir el teclado ni mover el
                // caret si el gesto acaba siendo un pan (ver `Ended`).
                let outcome = self.update_hover(tree, viewport);
                let target = hit_test(tree, viewport, point);
                self.pressed = target;
                // Bubbling v1: el tap se despacha al ancestro con handler
                // de click (o al propio hit crudo si no hay).
                self.click_target = target.map(|id| tree.click_ancestor_or_self(id).unwrap_or(id));
                // Capturas NUEVAS opt-in (S0): drag táctil o long press.
                // Sin handler en la cadena no se instala nada y el gesto
                // conserva el pan/tap existente.
                self.begin_touch_capture(tree, target, point, now);
                outcome
            }
            TouchPhase::Moved => {
                if self.active_touch != Some(touch.id) {
                    return InputOutcome::NOTHING;
                }
                // R1: el dedo que arrastra el indicador solo mueve su offset
                // (delta · max / travel). Sin pan, hover, click ni tracker.
                if self
                    .indicator_drag
                    .is_some_and(|drag| drag.touch_id == Some(touch.id))
                {
                    self.cursor = Some(point);
                    return self.handle_indicator_drag_move(tree);
                }
                // Muestra del flick: se toma en el punto y el instante reales
                // del Moved activo (nunca en un dedo ajeno).
                self.touch_fling.record(point, now);
                let previous = self.cursor.replace(point);
                // SLOP-FIRST: un movimiento real desde el inicio cancela el
                // long press PENDIENTE antes de sondear el deadline. Aunque
                // el evento llegue justo en/después de los 500 ms, un dedo
                // que ya se desplazó > slop NO resucita como long press; el
                // pan existente sigue EXACTAMENTE como antes.
                if let Some(state) = self.touch_long_press
                    && !state.activated
                    && point_distance(point, state.start) > TOUCH_TAP_MAX_DISTANCE
                {
                    self.touch_long_press = None;
                }
                // Posición vigente del gesto para el poll del timer (sin
                // usar el cursor compartido con el ratón).
                if let Some(current) = self.touch_long_press.as_mut()
                    && !current.activated
                {
                    current.last = point;
                }
                // Camino de EVENTO para el deadline: si el long press venció
                // antes de que el loop despertara, se activa AQUÍ (Started
                // una vez, con la posición ACTUAL) antes de procesar este
                // Moved, igual que hará `about_to_wait` en el despertar.
                let timer = self.poll_touch_long_press(tree, now);
                // El hover sigue al dedo: enter/leave pueden mutar la UI y
                // el outcome de eso viaja en `outcome.repaint`.
                let mut outcome = self.update_hover(tree, viewport);
                outcome.repaint = outcome.repaint || timer.repaint;
                // El hover o el long press pudieron ocultar el destino.
                outcome.repaint |= self.cancel_lost_targets(tree);
                // Capturas nuevas (S0): un drag táctil capturado o un long
                // press YA activo consumen el gesto (sin pan ni click). Un
                // long press PENDIENTE no se consume: el flujo existente
                // sigue con el pan.
                if let Some(capture) = self.advance_touch_capture(tree, point) {
                    outcome.repaint = outcome.repaint || capture.repaint;
                    return outcome;
                }
                // Slop PEGAJOSO: superar el umbral desde el inicio (en
                // CUALQUIER momento del gesto) convierte el gesto en pan.
                if let Some(start) = self.touch_start
                    && point_distance(point, start) > TOUCH_TAP_MAX_DISTANCE
                {
                    self.touch_panned = true;
                    // Un pan/scroll táctil no puede emparejar con un tap
                    // anterior: la secuencia ya no es un doble tap válido.
                    self.double_tap_pending = None;
                }
                // PAN con routing POR EJE desde la cadena del PRESIONADO
                // (guard de ids muertos: un handler pudo removerlo entre
                // eventos — H9). Mismo criterio que la rueda: cada eje busca
                // su primer contenedor con overflow REAL y un eje sin
                // contenedor se descarta (antes un scrolleable sin recorrido
                // en ese eje se comía el delta clampeándolo a 0 y bloqueaba
                // al ancestro que sí podía scrollear). La diagonal reparte
                // X e Y en llamadas independientes, igual que la rueda.
                if let Some(previous) = previous {
                    let delta = [point[0] - previous[0], point[1] - previous[1]];
                    // Misma convención de signo que la rueda: delta > 0
                    // (arrastrar hacia abajo) DISMINUYE el offset.
                    //
                    // EJE X: resolver y revalidar ANTES de tocar el árbol.
                    // `set_scroll_offset` puede disparar `on_scroll`, que muta
                    // la UI libremente (contrato del árbol).
                    if let Some(pressed) = self.pressed.filter(|id| tree.contains(*id))
                        && let Some(container) = nearest_scrollable_for_axis(tree, pressed, 0)
                        && tree.contains(container)
                    {
                        tree.cancel_smooth_scroll(container);
                        let [offset_x, offset_y] = tree.scroll_offset(container);
                        let applied =
                            tree.set_scroll_offset(container, [offset_x - delta[0], offset_y]);
                        outcome.repaint = outcome.repaint || applied != [offset_x, offset_y];
                    }
                    outcome.repaint |= self.cancel_lost_targets(tree);
                    // EJE Y: el `on_scroll` del eje X pudo eliminar el
                    // PRESIONADO (objetivo crudo del pan) o cualquier
                    // contenedor. NO se asume validez cacheada: se revalida
                    // `pressed` antes de caminar la cadena (un id muerto aquí
                    // paniquearía en `scrollable`/`scroll_max`) y el
                    // contenedor resuelto antes de acceder a su offset.
                    if let Some(pressed) = self.pressed.filter(|id| tree.contains(*id))
                        && let Some(container) = nearest_scrollable_for_axis(tree, pressed, 1)
                        && tree.contains(container)
                    {
                        tree.cancel_smooth_scroll(container);
                        let [offset_x, offset_y] = tree.scroll_offset(container);
                        let applied =
                            tree.set_scroll_offset(container, [offset_x, offset_y - delta[1]]);
                        outcome.repaint = outcome.repaint || applied != [offset_x, offset_y];
                    }
                }
                outcome
            }
            TouchPhase::Ended => {
                if self.active_touch != Some(touch.id) {
                    return InputOutcome::NOTHING;
                }
                // R1: soltar el dedo del indicador termina el arrastre SIN
                // click ni fling (el tracker se descarta entero).
                if self
                    .indicator_drag
                    .is_some_and(|drag| drag.touch_id == Some(touch.id))
                {
                    self.finish_indicator_drag(tree);
                    self.touch_fling.reset();
                    self.cancel_scroll_fling();
                    self.active_touch = None;
                    self.touch_start = None;
                    self.touch_panned = false;
                    self.pressed = None;
                    self.click_target = None;
                    let hover = self.clear_hover(tree);
                    return InputOutcome {
                        repaint: true,
                        cursor_changed: hover.cursor_changed,
                    };
                }
                // SLOP-FIRST (espejo de Moved): si el dedo terminó a más de
                // 8 px del inicio, el long press pendiente se cancela ANTES
                // del poll, aunque el `Ended` llegue en/después del
                // deadline. No hay long press ni click; tampoco se resucita
                // un timer ya cancelado.
                if let Some(state) = self.touch_long_press
                    && !state.activated
                    && point_distance(point, state.start) > TOUCH_TAP_MAX_DISTANCE
                {
                    self.touch_long_press = None;
                }
                // Posición vigente para un `Ended` stationary dentro del
                // slop: el poll debe usar el punto final del gesto táctil,
                // no el cursor del ratón.
                if let Some(current) = self.touch_long_press.as_mut()
                    && !current.activated
                {
                    current.last = point;
                }
                // Camino de EVENTO: levantar el dedo justo después del
                // deadline no debe escapar como tap. Se activa el long press
                // (Started UNA vez) antes de decidir; el cierre de abajo lo
                // consume como Ended sin click.
                let mut timer_repaint = self.poll_touch_long_press(tree, now).repaint;
                timer_repaint |= self.cancel_lost_targets(tree);
                // Tap = gesto corto que nunca hizo pan (el slop es de la
                // distancia inicio→fin, medida ANTES de soltar el estado).
                let distance = self.touch_start.map(|start| point_distance(point, start));
                // Si lo tocado se ocultó con el dedo apoyado (p. ej. se cubrió
                // su página), soltar no activa, no enfoca ni quita el foco.
                let is_tap = !self.touch_panned
                    && !self.touch_lost
                    && distance.is_some_and(|d| d <= TOUCH_TAP_MAX_DISTANCE)
                    && !self.pressed.is_some_and(|id| tree.is_display_hidden(id));
                // Posición de `Started` del gesto: la usa el doble tap para
                // medir la separación entre los dos inicios. Debe capturarse
                // ANTES de limpiar `touch_start` más abajo.
                let tap_start = self.touch_start;
                // Capturas nuevas (S0): un long press ACTIVO o un drag táctil
                // capturado cierran su gesto sin click ni cambio de foco. Un
                // long press PENDIENTE muere aquí y el gesto cae al tap
                // existente (nunca llegó a activarse).
                let active_long_press =
                    self.touch_long_press.take().filter(|state| state.activated);
                let touch_drag = self.touch_drag_state.take();
                if let Some(state) = touch_drag {
                    // El cierre de la captura se registra ANTES de limpiar el
                    // gesto. Si el widget capturado ya murió, el cierre es una
                    // cancelación aunque el dedo levante: no hay destinatario
                    // para `Ended`.
                    let cancelled = !tree.contains(state.widget);
                    self.record_touch_capture_end(state, cancelled);
                }
                if active_long_press.is_some() || touch_drag.is_some() {
                    self.active_touch = None;
                    self.touch_start = None;
                    self.touch_panned = false;
                    // Una captura S0 NUNCA lanza momentum: se descarta el
                    // tracker y cualquier fling residual.
                    self.touch_fling.reset();
                    self.cancel_scroll_fling();
                    // Un `Ended` de captura repinta aunque no haya despachado
                    // fases (sin slop): la app necesita un frame para recoger
                    // la señal de cierre.
                    let mut outcome = InputOutcome {
                        repaint: timer_repaint || touch_drag.is_some(),
                        cursor_changed: false,
                    };
                    if let Some(state) = active_long_press
                        && tree.contains(state.widget)
                        && tree.contains(state.target)
                    {
                        let info = LongPressInfo {
                            phase: LongPressPhase::Ended,
                            position: point,
                            target: state.target,
                        };
                        tree.invoke_on_long_press(state.widget, &info);
                        outcome.repaint = true;
                    }
                    if let Some(state) = touch_drag
                        && state.started
                        && tree.contains(state.widget)
                    {
                        let info = DragInfo {
                            phase: DragPhase::Ended,
                            position: point,
                            delta: delta_between(state.last, point),
                            total: delta_between(state.start, point),
                            modifiers: self.keyboard.modifiers(),
                        };
                        tree.invoke_on_touch_drag(state.widget, &info);
                        outcome.repaint = true;
                    }
                    self.pressed = None;
                    self.click_target = None;
                    let hover = self.clear_hover(tree);
                    outcome.repaint = outcome.repaint || hover.repaint;
                    outcome.cursor_changed = hover.cursor_changed;
                    return outcome;
                }
                // FLING v1: se decide ANTES de limpiar `pressed`, porque el
                // routing por eje parte de la cadena del objetivo crudo del
                // press. Solo lanza con pan pegajoso y muestras recientes; el
                // tracker se descarta en TODOS los cierres.
                self.launch_scroll_fling(tree, now);
                // Fin de pan SIN fling: CSS Scroll Snap ajusta ahora. La
                // dirección del offset es la opuesta al dedo (misma convención
                // que el pan). Con fling, el ajuste lo hace `poll_scroll_fling`
                // al agotarse el momentum.
                let fling_launched = self.scroll_fling.is_some();
                let pan_direction = self
                    .touch_start
                    .map_or([0.0; 2], |start| [start[0] - point[0], start[1] - point[1]]);
                if !fling_launched
                    && self.touch_panned
                    && let Some(pressed) = self.pressed.filter(|id| tree.contains(*id))
                {
                    let mut containers: Vec<(WidgetId, [f32; 2])> = Vec::new();
                    for axis in 0..2 {
                        let Some(container) = nearest_scrollable_for_axis(tree, pressed, axis)
                        else {
                            continue;
                        };
                        let direction = if pan_direction[axis] > 0.0 {
                            1.0
                        } else if pan_direction[axis] < 0.0 {
                            -1.0
                        } else {
                            0.0
                        };
                        if let Some(entry) = containers.iter_mut().find(|(id, _)| *id == container)
                        {
                            entry.1[axis] = direction;
                        } else {
                            let mut directions = [0.0; 2];
                            directions[axis] = direction;
                            containers.push((container, directions));
                        }
                    }
                    for (container, directions) in containers {
                        let _ = tree.start_scroll_snap_at(container, directions, now);
                    }
                }
                self.touch_fling.reset();
                self.active_touch = None;
                self.touch_start = None;
                self.touch_panned = false;
                let mut outcome = InputOutcome {
                    repaint: timer_repaint,
                    cursor_changed: false,
                };
                // Blur de fondo SOLO en un tap terminado (nunca tras pan):
                // se decide sobre el objetivo CRUDO del press y ANTES de
                // limpiar el estado del gesto. Si no hay ancestro enfocable,
                // clicable ni arrastrable, el tap es "fondo" y debe soltar el
                // foco con la API del árbol (dispara blur/IME existentes);
                // controles clicables no enfocables, backdrops con click y
                // drags quedan excluidos para no robar el foco.
                let background = if is_tap {
                    self.pressed.filter(|id| is_background_target(tree, *id))
                } else {
                    None
                };
                // Doble tap opt-in (W1): el handler se RESUELVE ahora (antes
                // del foco/click, que pueden mutar el árbol) desde el objetivo
                // CRUDO del press; la invocación se hace DESPUÉS del click del
                // segundo tap y del blur de fondo.
                let double_tap_candidate = if is_tap {
                    self.pressed
                        .filter(|id| tree.contains(*id))
                        .and_then(|raw| {
                            tree.double_tap_ancestor_or_self(raw)
                                .map(|handler| (handler, raw))
                        })
                } else {
                    None
                };
                // Click-to-focus TÁCTIL DIFERIDO al tap CONFIRMADO: se
                // resuelve desde el objetivo CRUDO del press (hit → ancestro
                // enfocable más cercano) con guard de id vivo, y se aplica
                // ANTES del click. Los editores re-piden el IME desde su
                // handler de click y `request_ime` exige
                // `focused == ime_active`; si el foco aún no está puesto la
                // petición se pierde. Un pan NO llega aquí: no enfoca ni
                // mueve el caret. Sin ancestro enfocable el foco no cambia
                // (un objetivo de fondo lo limpia más abajo).
                if is_tap
                    && let Some(pressed) = self.pressed.filter(|id| tree.contains(*id))
                    && let Some(focus) = focus_ancestor_or_self(tree, pressed)
                {
                    let previous_focus = tree.focused();
                    // Anclaje ACOTADO: solo el PROPIO control tocado, cuando
                    // es el destino del click y es scrolleable (p. ej. el
                    // viewport de un `TextArea`, cuyo `on_focus` autoscrollea
                    // al caret viejo). No se recorren ni restauran ancestros:
                    // un `on_focus` intencional que desplace un scroller
                    // padre se respeta. El offset capturado puede cambiar
                    // durante `set_focus` (autoscroll) y se restaura antes
                    // del click para traducir la coordenada contra lo que el
                    // usuario veía. Puede dispararse `on_scroll` por el
                    // autoscroll y por la restauración: no se promete
                    // atomicidad de callbacks.
                    let anchor = if previous_focus != Some(focus)
                        && self.click_target == Some(focus)
                        && tree.scrollable(focus)
                    {
                        Some((focus, tree.scroll_offset(focus)))
                    } else {
                        None
                    };
                    tree.set_focus_with_reason(Some(focus), FocusReason::Pointer);
                    if let Some((id, offset)) = anchor
                        && tree.contains(id)
                        && tree.scroll_offset(id) != offset
                    {
                        tree.set_scroll_offset(id, offset);
                    }
                    // `set_focus` es no-op si el foco no cambia; solo el
                    // cambio efectivo (blur/focus handlers, caret/fondo)
                    // merece un frame nuevo.
                    outcome.repaint = outcome.repaint || tree.focused() != previous_focus;
                }
                // El foco pudo ocultar lo tocado: entonces no hay click.
                outcome.repaint |= self.cancel_lost_targets(tree);
                // El tap dispara el objetivo RESUELTO del press (bubbling
                // v1): tocar el label de un botón invoca el click del
                // contenedor. El guard de ids muertos sigue vigente.
                if is_tap
                    && let Some(click_target) = self.click_target.filter(|id| tree.contains(*id))
                {
                    // Posición lógica del tap: el cursor interno ya se
                    // actualizó en Started/Moved (misma convención que el
                    // ratón); `point` es el fallback del propio Ended.
                    let position = self.cursor.unwrap_or(point);
                    // Orden documentado (espejo del ratón): clásico primero,
                    // con posición después. El táctil NUNCA es multi-click:
                    // el conteo se fuerza a 1 durante el despacho.
                    tree.set_pointer_click_count(1);
                    tree.invoke_on_click(click_target);
                    tree.invoke_on_click_at(click_target, position);
                    tree.set_pointer_click_count(1);
                    // Los handlers pueden mutar la UI (contador, highlight).
                    outcome.repaint = true;
                }
                // Fondo inerte: soltar el foco. `set_focus(None)` es no-op sin
                // foco (sin bump ni blur); solo pedimos repaint si HABÍA foco,
                // porque el blur puede cambiar la UI (p. ej. apagar el IME).
                // El click anterior es un no-op por construcción (un objetivo
                // de fondo no tiene ancestro con handler), así que el widget
                // sigue vivo y `set_focus` puede disparar su blur.
                if background.is_some() && tree.focused().is_some() {
                    tree.set_focus(None);
                    outcome.repaint = true;
                }
                // Doble tap opt-in (W1): DESPUÉS del click normal del segundo
                // tap y del blur/foco existentes. Ambos clicks ya se
                // dispararon; el handler puede mutar la UI y el registro se
                // actualiza solo si handler y objetivo siguen vivos. Un
                // gesto no-tap, un tap sin handler o un handler muerto
                // descartan la pareja para no cruzar secuencias inválidas.
                if is_tap
                    && !self.touch_lost
                    && let Some(start) = tap_start
                    && let Some((handler, target)) =
                        double_tap_candidate.filter(|(handler, target)| {
                            tree.contains(*handler) && tree.contains(*target)
                        })
                {
                    if self.remember_or_fire_double_tap(tree, handler, target, start, now) {
                        outcome.repaint = true;
                    }
                } else {
                    self.double_tap_pending = None;
                }
                self.pressed = None;
                self.click_target = None;
                // Levantar el dedo limpia el hover (leave si había): sin
                // puntero físico no queda resaltado residual en pantalla.
                let hover = self.clear_hover(tree);
                outcome.repaint = outcome.repaint || hover.repaint;
                outcome.cursor_changed = hover.cursor_changed;
                outcome
            }
            TouchPhase::Cancelled => {
                if self.active_touch != Some(touch.id) {
                    return InputOutcome::NOTHING;
                }
                // R1: cancelar el dedo del indicador cierra el arrastre limpio
                // (sin click ni fling).
                if self
                    .indicator_drag
                    .is_some_and(|drag| drag.touch_id == Some(touch.id))
                {
                    self.finish_indicator_drag(tree);
                    self.touch_fling.reset();
                    self.cancel_scroll_fling();
                    self.active_touch = None;
                    self.touch_start = None;
                    self.touch_panned = false;
                    self.pressed = None;
                    self.click_target = None;
                    let hover = self.clear_hover(tree);
                    return InputOutcome {
                        repaint: true,
                        cursor_changed: hover.cursor_changed,
                    };
                }
                // Capturas nuevas (S0): Cancelled si ya habían empezado.
                let capture_repaint = self.cancel_touch_captures(tree, true);
                // Un Cancel NUNCA lanza fling y descarta el tracker.
                self.touch_fling.reset();
                let fling_cancelled = self.cancel_scroll_fling();
                self.active_touch = None;
                self.touch_start = None;
                self.touch_panned = false;
                // Sin click: solo limpiar. Repintar si había algo visible
                // que limpiar (hover resaltado o widget presionado).
                let pressed_cleared = self.pressed.take().is_some();
                self.click_target = None;
                let mut outcome = self.clear_hover(tree);
                outcome.repaint =
                    outcome.repaint || pressed_cleared || capture_repaint || fling_cancelled;
                outcome
            }
        }
    }
}

/// ¿El evento expresa una intención del usuario? Mover el cursor o entrar en
/// la ventana no lo es; pulsar, tocar, girar la rueda o teclear, sí.
fn is_user_interaction(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
        WindowEvent::KeyboardInput {
            event,
            is_synthetic,
            ..
        } => !*is_synthetic && event.state == ElementState::Pressed,
        WindowEvent::Touch(touch) => touch.phase == TouchPhase::Started,
        WindowEvent::MouseWheel { .. }
        | WindowEvent::PinchGesture { .. }
        | WindowEvent::DoubleTapGesture { .. } => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Paint;
    use crate::keyboard::{EngineKey, KeyInfo, KeyboardState};
    use crate::text_selection::test_support::{FakeShowMode, install_fake};
    use crate::text_selection::{
        SelectionAction, SelectionMenuEvent, poll_platform_selection_menu,
    };
    use crate::{TextArea, TextAreaOpts, TextField, TextFieldOpts, TextStyle};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use taffy::prelude::{Style, auto, length, percent, zero};
    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, TouchPhase};

    /// Viewport de los tests: 400×300 lógicos.
    const VIEWPORT: [f32; 2] = [400.0, 300.0];

    /// Viewport como `Size<f32>` para el layout (azúcar de los tests).
    fn vp() -> taffy::Size<f32> {
        taffy::Size {
            width: 400.0,
            height: 300.0,
        }
    }

    /// Eventos sintéticos (`DeviceId::dummy()`, escala 1: físico == lógico).
    fn cursor_moved(x: f64, y: f64) -> WindowEvent {
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(x, y),
        }
    }

    fn press() -> WindowEvent {
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        }
    }

    fn release() -> WindowEvent {
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Released,
            button: MouseButton::Left,
        }
    }

    fn wheel_lines(y: f32) -> WindowEvent {
        WindowEvent::MouseWheel {
            device_id: DeviceId::dummy(),
            delta: MouseScrollDelta::LineDelta(0.0, y),
            phase: TouchPhase::Moved,
        }
    }

    /// Igual que [`wheel_lines`] pero con componente X: `LineDelta(x, y)`.
    fn wheel_lines_xy(x: f32, y: f32) -> WindowEvent {
        WindowEvent::MouseWheel {
            device_id: DeviceId::dummy(),
            delta: MouseScrollDelta::LineDelta(x, y),
            phase: TouchPhase::Moved,
        }
    }

    fn cursor_left() -> WindowEvent {
        WindowEvent::CursorLeft {
            device_id: DeviceId::dummy(),
        }
    }

    /// Alimenta un evento al `InputState` con la viewport estándar y
    /// scale factor 1.0.
    fn feed(input: &mut InputState, tree: &mut WidgetTree, event: &WindowEvent) -> InputOutcome {
        input.handle_window_event(tree, VIEWPORT, event, 1.0)
    }

    /// Árbol estándar de los tests: raíz fila + A (0..100 de ancho) y
    /// B (50..150, margin izquierdo −50): solapan en 50..100 y B se pinta
    /// ENCIMA (segundo hermano, orden de pintado posterior).
    fn overlap_tree() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let fixed = |width: f32| Style {
            size: taffy::Size {
                width: length(width),
                height: percent(1.0),
            },
            flex_shrink: 0.0,
            ..Style::default()
        };
        let a = tree.create_widget(Some(root), fixed(100.0), Paint::None);
        // Margin izquierdo NEGATIVO: B arranca en x=50 y solapa a A.
        let b = tree.create_widget(
            Some(root),
            Style {
                margin: taffy::Rect {
                    left: length(-50.0),
                    right: zero(),
                    top: zero(),
                    bottom: zero(),
                },
                ..fixed(100.0)
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        (tree, root, a, b)
    }

    // ------------------------------------------------------------------
    // H1. Hit-test: dentro/fuera, topmost entre hermanos solapados,
    //     anidado profundo.
    // ------------------------------------------------------------------
    #[test]
    fn hit_test_inside_outside_topmost_and_nesting() {
        let (tree, root, a, b) = overlap_tree();

        // Dentro de A (zona no solapada).
        assert_eq!(hit_test(&tree, VIEWPORT, [25.0, 50.0]), Some(a));
        // Zona de solape (50..100): gana B (topmost: último hermano pintado).
        assert_eq!(hit_test(&tree, VIEWPORT, [75.0, 50.0]), Some(b));
        // Dentro de B pero fuera de A (100..150).
        assert_eq!(hit_test(&tree, VIEWPORT, [120.0, 50.0]), Some(b));
        // Fuera de ambos pero dentro de la raíz: la raíz es objetivo
        // (contenedor Paint::None recibe eventos).
        assert_eq!(hit_test(&tree, VIEWPORT, [300.0, 50.0]), Some(root));
        // Fuera de la viewport: nada.
        assert_eq!(hit_test(&tree, VIEWPORT, [450.0, 50.0]), None);
        assert_eq!(hit_test(&tree, VIEWPORT, [-1.0, 50.0]), None);
        assert_eq!(hit_test(&tree, VIEWPORT, [200.0, 350.0]), None);

        // Anidado profundo: hijo de B → el nieto gana sobre B. B está en
        // x=50..150; el hijo (fila de B) en x=50..90, y=0..40.
        let mut tree = tree;
        let child = tree.create_widget(
            Some(b),
            Style {
                size: taffy::Size {
                    width: length(40.0),
                    height: length(40.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(hit_test(&tree, VIEWPORT, [60.0, 10.0]), Some(child));
    }

    #[test]
    fn hit_test_rotate_y_with_parent_perspective_uses_projected_trapezoid() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(parent),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        // perspective(100) en el padre + rotateY(−45°) en el hijo: el borde
        // derecho proyectado cae más allá de x=100.
        tree.set_perspective(parent, Some(100.0));
        tree.set_rotate_y(child, -45.0);
        assert_eq!(
            hit_test(&tree, VIEWPORT, [103.0, 50.0]),
            Some(child),
            "dentro del trapecio proyectado aunque fuera de la caja original"
        );
        assert_ne!(
            hit_test(&tree, VIEWPORT, [5.0, 50.0]),
            Some(child),
            "fuera del trapecio aunque dentro de la caja original"
        );
    }

    fn p3d_card_tree() -> (
        WidgetTree,
        WidgetId,
        WidgetId,
        WidgetId,
        WidgetId,
        WidgetId,
        WidgetId,
    ) {
        use crate::tree::{BackfaceVisibility, TransformStyle};
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let card = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_perspective(card, Some(800.0));
        tree.set_transform_style(card, TransformStyle::Preserve3d);
        let face_style = || Style {
            size: taffy::Size {
                width: length(100.0),
                height: length(100.0),
            },
            position: taffy::Position::Absolute,
            inset: taffy::Rect {
                left: length(0.0),
                right: length(0.0),
                top: length(0.0),
                bottom: length(0.0),
            },
            ..Style::default()
        };
        let front = tree.create_widget(
            Some(card),
            face_style(),
            Paint::Solid {
                color: [1.0, 0.0, 0.0, 1.0],
            },
        );
        tree.set_transform_style(front, TransformStyle::Preserve3d);
        tree.set_translate_z(front, 5.0);
        tree.set_backface_visibility(front, BackfaceVisibility::Hidden);
        let front_button = tree.create_widget(
            Some(front),
            Style {
                size: taffy::Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                position: taffy::Position::Absolute,
                inset: taffy::Rect {
                    left: length(25.0),
                    right: auto(),
                    top: length(25.0),
                    bottom: auto(),
                },
                ..Style::default()
            },
            Paint::Solid {
                color: [0.0, 0.0, 1.0, 1.0],
            },
        );
        let back = tree.create_widget(
            Some(card),
            face_style(),
            Paint::Solid {
                color: [0.0, 1.0, 0.0, 1.0],
            },
        );
        tree.set_rotate_y(back, 180.0);
        tree.set_backface_visibility(back, BackfaceVisibility::Hidden);
        let back_button = tree.create_widget(
            Some(back),
            Style {
                size: taffy::Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                position: taffy::Position::Absolute,
                inset: taffy::Rect {
                    left: length(25.0),
                    right: auto(),
                    top: length(25.0),
                    bottom: auto(),
                },
                ..Style::default()
            },
            Paint::Solid {
                color: [0.0, 0.0, 0.0, 1.0],
            },
        );
        assert!(tree.compute_layout(root, vp()));
        (tree, root, card, front, front_button, back, back_button)
    }

    #[test]
    fn preserve_3d_flip_hit_test_tracks_visible_face_and_2d_button() {
        let (mut tree, _, card, front, front_button, back, back_button) = p3d_card_tree();
        for (rotation, expected) in [(0.0, front_button), (180.0, back_button)] {
            tree.set_rotate_y(card, rotation);
            assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(expected));
        }
        assert_eq!(tree.parent(front_button), Some(front));
        assert_eq!(tree.parent(back_button), Some(back));
    }

    #[test]
    fn preserve_3d_hit_test_prefers_nearer_plane_over_later_tree_sibling() {
        use crate::tree::TransformStyle;
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let context = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_perspective(context, Some(900.0));
        tree.set_transform_style(context, TransformStyle::Preserve3d);
        let plane = |tree: &mut WidgetTree, color| {
            tree.create_widget(
                Some(context),
                Style {
                    size: taffy::Size {
                        width: length(100.0),
                        height: length(100.0),
                    },
                    ..Style::default()
                },
                Paint::Solid { color },
            )
        };
        let near = plane(&mut tree, [1.0, 0.0, 0.0, 1.0]);
        tree.set_translate_z(near, 70.0);
        let later_far = plane(&mut tree, [0.0, 1.0, 0.0, 1.0]);
        tree.set_translate_z(later_far, -50.0);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(near));
        assert_eq!(tree.children(context), &[near, later_far]);
    }

    #[test]
    fn flattened_preserve_3d_keeps_historical_reverse_paint_hit_order() {
        use crate::tree::TransformStyle;
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let context = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_transform_style(context, TransformStyle::Preserve3d);
        tree.set_opacity(context, 0.5);
        let first = tree.create_widget(
            Some(context),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::Solid {
                color: [1.0, 0.0, 0.0, 1.0],
            },
        );
        let later = tree.create_widget(
            Some(context),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::Solid {
                color: [0.0, 1.0, 0.0, 1.0],
            },
        );
        tree.set_translate_z(first, 70.0);
        tree.set_translate_z(later, -50.0);
        assert!(tree.compute_layout(root, vp()));
        assert!(tree.p3d_hit_planes(context).is_empty());
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(later));
    }

    #[test]
    fn preserve_3d_hit_winner_matches_last_painted_containing_plane() {
        let (mut tree, _, context, _, front_button, _, back_button) = p3d_card_tree();
        let point = [50.0, 50.0];
        let mut scene = crate::scene::Scene::new();
        tree.build_scene(&mut scene);
        let planes = tree.p3d_hit_planes(context);
        let mut painted = Vec::new();
        for span in scene.spans() {
            if let crate::scene::SceneSpan::LayerBegin { params, .. } = span
                && let Some(layer) = scene.layer_params().get(*params as usize)
                && let Some(homography) = layer.homography
                && let Some(plane) = planes.iter().find(|plane| plane.homography == homography)
            {
                painted.push(plane.id);
            }
        }
        let winner = *painted.last().expect("hay planos visibles");
        let actual = hit_test(&tree, VIEWPORT, point).expect("hit esperado");
        assert!(
            actual == front_button || actual == back_button,
            "hit de cara: {actual:?}; orden pintado={painted:?}; winner={winner:?}"
        );
        let actual_plane = if actual == front_button {
            planes
                .iter()
                .find(|p| p.id == tree.parent(front_button).unwrap())
                .unwrap()
                .id
        } else {
            planes
                .iter()
                .find(|p| p.id == tree.parent(back_button).unwrap())
                .unwrap()
                .id
        };
        assert_eq!(actual_plane, winner);
    }

    #[test]
    fn backface_hidden_uses_the_same_inherited_affine_as_paint() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(parent),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::Solid {
                color: [0.0, 0.0, 0.0, 1.0],
            },
        );
        assert!(tree.compute_layout(root, vp()));
        tree.set_scale(parent, [-1.0, 1.0]);
        tree.set_backface_visibility(child, crate::tree::BackfaceVisibility::Hidden);

        // rotateY 0: sin componente 3D. Paint y hit-test ven al hijo.
        let mut scene = crate::scene::Scene::new();
        tree.build_scene(&mut scene);
        assert_eq!(scene.rects().len(), 1, "rotateY 0 se pinta");
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(child));

        // rotateY 180: la cara trasera se oculta aunque un ancestro 2D esté
        // espejado (el paint hornea el espejo en la capa del ancestro y NO
        // invierte el culling). Paint y hit-test deben coincidir.
        tree.set_rotate_y(child, 180.0);
        scene.clear();
        tree.build_scene(&mut scene);
        let painted = !scene.rects().is_empty();
        let hit = hit_test(&tree, VIEWPORT, [50.0, 50.0]) == Some(child);
        assert_eq!(painted, hit, "paint y hit-test comparten el criterio");
        assert!(!painted, "la cara trasera se oculta");

        // Control sin espejo: la misma rotación oculta la capa en ambos.
        tree.set_scale(parent, [1.0, 1.0]);
        scene.clear();
        tree.build_scene(&mut scene);
        assert!(
            scene.rects().is_empty(),
            "sin espejo no se pinta la trasera"
        );
        assert_ne!(
            hit_test(&tree, VIEWPORT, [50.0, 50.0]),
            Some(child),
            "sin espejo el hit-test tampoco devuelve la trasera"
        );
    }

    // ------------------------------------------------------------------
    // H1b. transform 2D: el hit-test aplica la inversa de la afín acumulada,
    //      así que acierta en la posición VISUAL y falla en la original.
    // ------------------------------------------------------------------
    #[test]
    fn hit_test_follows_translate_and_descends_with_inverse() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                padding: taffy::Rect::length(10.0),
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(parent),
            Style {
                size: taffy::Size {
                    width: length(20.0),
                    height: length(20.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(hit_test(&tree, VIEWPORT, [15.0, 15.0]), Some(child));

        tree.set_translate(parent, [200.0, 100.0]);
        assert!(
            !tree.needs_layout(vp()),
            "el hit-test no debe forzar layout"
        );
        assert_eq!(
            hit_test(&tree, VIEWPORT, [215.0, 115.0]),
            Some(child),
            "el hijo se hitea en su posición visual trasladada"
        );
        assert_eq!(
            hit_test(&tree, VIEWPORT, [15.0, 15.0]),
            Some(root),
            "la posición original ya no pega al subárbol trasladado"
        );
    }

    #[test]
    fn hit_test_applies_scale_around_center_and_zero_scale_takes_no_hits() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let child = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));

        // Escala 2 alrededor del centro (50,50): la caja visual es
        // (-50,-50)..(150,150). (120,50) está FUERA de la original pero
        // dentro de la escalada.
        tree.set_scale(child, [2.0, 2.0]);
        assert_eq!(hit_test(&tree, VIEWPORT, [120.0, 50.0]), Some(child));
        assert_eq!(
            hit_test(&tree, VIEWPORT, [50.0, 50.0]),
            Some(child),
            "el centro no se mueve"
        );

        // Escala 0.5: la caja visual es 25..75. (10,10) está dentro de la
        // original pero fuera de la visual.
        tree.set_scale(child, [0.5, 0.5]);
        assert_eq!(hit_test(&tree, VIEWPORT, [10.0, 10.0]), Some(root));
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(child));

        // Escala 0: afín no invertible ⇒ ni el nodo ni su subárbol.
        tree.set_scale(child, [0.0, 0.0]);
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(root));
    }

    #[test]
    fn hit_test_rotated_parent_maps_child_to_rotated_position() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(parent),
            Style {
                size: taffy::Size {
                    width: length(20.0),
                    height: length(20.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(hit_test(&tree, VIEWPORT, [10.0, 10.0]), Some(child));

        // Rotación 90° alrededor del centro (50,50): el centro del hijo
        // (10,10) pasa a (90,10).
        tree.set_rotate(parent, 90.0);
        assert_eq!(
            hit_test(&tree, VIEWPORT, [90.0, 10.0]),
            Some(child),
            "el hijo se hitea en su posición rotada"
        );
        assert_eq!(
            hit_test(&tree, VIEWPORT, [10.0, 10.0]),
            Some(parent),
            "la posición original ya no pega al hijo"
        );
    }

    // ------------------------------------------------------------------
    // H1c. Clip bajo transforms: el cursor LOCAL sirve para bounds, pero el
    //      clip heredado vive en coordenadas de escena; un hijo trasladado
    //      dentro de un scroller transformado debe respetar el recorte
    //      exactamente como lo emite `build_scene`.
    // ------------------------------------------------------------------
    #[test]
    fn hit_test_translated_child_inside_transformed_scroller_uses_scene_clip() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                overflow: taffy::Point {
                    x: taffy::Overflow::Scroll,
                    y: taffy::Overflow::Scroll,
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        tree.set_translate(scroller, [30.0, 40.0]);
        tree.set_translate(child, [80.0, 80.0]);

        // Pintado del hijo: (110,120)-(210,220). Clip del scroller (afín
        // acumulada): (30,40)-(130,140). (115,125) cae en la parte visible.
        assert_eq!(hit_test(&tree, VIEWPORT, [115.0, 125.0]), Some(child));
        // (150,150) cae en la caja PINTADA del hijo pero FUERA del clip.
        assert_ne!(
            hit_test(&tree, VIEWPORT, [150.0, 150.0]),
            Some(child),
            "la parte recortada no debe ser hitable"
        );
    }

    #[test]
    fn hit_test_rotated_scroller_uses_local_viewport_not_rotated_aabb() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                overflow: taffy::Point {
                    x: taffy::Overflow::Scroll,
                    y: taffy::Overflow::Scroll,
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let content = tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        tree.set_rotate(scroller, 45.0);

        // Local (120,50): fuera del viewport [0,100]² pero dentro del
        // contenido 200×200. En escena cae en (≈99.5, ≈99.5), dentro del AABB
        // del rombo rotado pero fuera del viewport REAL.
        assert_eq!(hit_test(&tree, VIEWPORT, [99.5, 99.5]), Some(root));

        // El centro (local 50,50 → escena 50,50) sí está en el viewport y en
        // el contenido: el hijo debe seguir siendo hitable.
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 50.0]), Some(content));
    }

    // ------------------------------------------------------------------
    // H1d. `Position::Fixed` bajo un padre transformado: la emisión descarta
    //      la afín de los ancestros, así que el hit-test debe usar el cursor
    //      de escena original y no el invertido por el padre.
    // ------------------------------------------------------------------
    #[test]
    fn hit_test_fixed_inside_translated_parent_uses_scene_cursor() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let fixed = tree.create_widget(
            Some(parent),
            Style {
                position: Position::Fixed,
                size: taffy::Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                inset: taffy::Rect {
                    left: length(10.0),
                    top: length(10.0),
                    right: auto(),
                    bottom: auto(),
                },
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        tree.set_translate(parent, [100.0, 50.0]);

        // El fixed se pinta anclado a la raíz en (10,10)-(60,60), no en la
        // posición trasladada del padre.
        assert_eq!(
            hit_test(&tree, VIEWPORT, [20.0, 20.0]),
            Some(fixed),
            "clicable en su posición pintada"
        );
        assert_ne!(
            hit_test(&tree, VIEWPORT, [120.0, 70.0]),
            Some(fixed),
            "la traslación del padre no mueve al fixed"
        );
    }

    // ------------------------------------------------------------------
    // H2. Display::None NO es hittable; Paint::None SÍ (panel intermedio).
    // ------------------------------------------------------------------
    #[test]
    fn hit_test_skips_display_none_but_hits_paint_none() {
        let (mut tree, root, a, _b) = overlap_tree();
        // Oculto colgado de la raíz: Display::None → layout 0×0 y JAMÁS
        // objetivo, aunque el punto caiga donde "estaría".
        let hidden = tree.create_widget(
            Some(root),
            Style {
                display: Display::None,
                size: taffy::Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                ..Style::default()
            },
            Paint::Solid { color: [1.0; 4] },
        );
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(
            hit_test(&tree, VIEWPORT, [25.0, 50.0]),
            Some(a),
            "el punto sobre la zona de A sigue pegando a A"
        );
        let hidden_layout = tree
            .layout(hidden)
            .expect("compute_hidden_layout asigna layout 0×0");
        assert_eq!(
            (hidden_layout.size.width, hidden_layout.size.height),
            (0.0, 0.0),
            "el oculto queda a 0×0: ninguna caja que hit-testear"
        );

        // Panel Paint::None INTERMEDIO: hijo → panel invisible → nieto.
        // El punto del nieto pega al nieto (más profundo) y el punto del
        // panel (fuera del nieto) pega al PANEL: un contenedor transparente
        // recibe eventos.
        let panel = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let grandchild = tree.create_widget(
            Some(panel),
            Style {
                size: taffy::Size {
                    width: length(10.0),
                    height: length(10.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        // El panel es el último item de la fila: x=150..200 (A 100 + B 50
        // efectivos), y=0..50; el nieto en x=150..160, y=0..10.
        assert_eq!(hit_test(&tree, VIEWPORT, [155.0, 5.0]), Some(grandchild));
        assert_eq!(
            hit_test(&tree, VIEWPORT, [190.0, 40.0]),
            Some(panel),
            "Paint::None es objetivo (panel transparente hittable)"
        );
    }

    // ------------------------------------------------------------------
    // H3. Máquina de clicks: mismo widget → 1; A→B → 0; fuera→dentro → 0;
    //     doble click → 2. Y click-to-focus (assign/clear).
    // ------------------------------------------------------------------
    #[test]
    fn click_fires_once_on_same_widget_only_and_focuses() {
        let (mut tree, root, a, b) = overlap_tree();
        tree.set_focusable(root, true);
        tree.set_focusable(a, true);
        tree.set_focusable(b, true);
        let clicks_a = Rc::new(RefCell::new(Vec::<String>::new()));
        let clicks_b = Rc::new(RefCell::new(0u32));
        let log_a = clicks_a.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                log_a.borrow_mut().push("click a".to_string());
            }),
        );
        let count_b = clicks_b.clone();
        tree.set_on_click(
            b,
            Box::new(move |_tree, _id| {
                *count_b.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        // 1) Press+release sobre A → EXACTAMENTE 1 handler y foco en A.
        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), Some(a), "click-to-focus AL PRESIONAR");
        feed(&mut input, &mut tree, &release());
        assert_eq!(*clicks_a.borrow(), ["click a".to_string()]);

        // 2) Press en A, mover a B, release → 0 clicks (en ninguno).
        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(120.0, 50.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks_a.borrow().len(),
            1,
            "release en B no repite el click de A"
        );
        assert_eq!(
            *clicks_b.borrow(),
            0,
            "B no recibe el click de un press en A"
        );

        // 3) Press en la raíz (x=300, sin A/B debajo), release DENTRO de A → 0.
        feed(&mut input, &mut tree, &cursor_moved(300.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(root),
            "el press sobre la raíz la enfoca (vacío relativo a A/B)"
        );
        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks_a.borrow().len(),
            1,
            "press fuera + release dentro → 0"
        );
        assert_eq!(*clicks_b.borrow(), 0);

        // 4) Doble click sobre B → 2 invocaciones (una por press+release).
        feed(&mut input, &mut tree, &cursor_moved(120.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &release());
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &release());
        assert_eq!(*clicks_b.borrow(), 2);

        // 5) Press sin objetivo (cursor fuera de la viewport) limpia el foco.
        feed(&mut input, &mut tree, &cursor_moved(450.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), None, "press en vacío limpia el foco");
        feed(&mut input, &mut tree, &release());
    }

    // ------------------------------------------------------------------
    // H4. Hover: mover de A a B → leave(A) ANTES que enter(B); CursorLeft →
    //     leave; icono de cursor solo cambia en transiciones.
    // ------------------------------------------------------------------
    #[test]
    fn hover_leaves_before_enters_and_cursor_left_clears() {
        let (mut tree, _root, a, b) = overlap_tree();
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let log_enter_a = log.clone();
        tree.set_on_hover_enter(
            a,
            Box::new(move |_tree, _id| {
                log_enter_a.borrow_mut().push("enter a".to_string());
            }),
        );
        let log_leave_a = log.clone();
        tree.set_on_hover_leave(
            a,
            Box::new(move |_tree, _id| {
                log_leave_a.borrow_mut().push("leave a".to_string());
            }),
        );
        let log_enter_b = log.clone();
        tree.set_on_hover_enter(
            b,
            Box::new(move |_tree, _id| {
                log_enter_b.borrow_mut().push("enter b".to_string());
            }),
        );
        let log_leave_b = log.clone();
        tree.set_on_hover_leave(
            b,
            Box::new(move |_tree, _id| {
                log_leave_b.borrow_mut().push("leave b".to_string());
            }),
        );
        let mut input = InputState::new();

        // A tiene handler de click → interactivo → cursor Pointer.
        tree.set_on_click(a, Box::new(|_, _| {}));

        // Entrar a A: enter y cursor Pointer (A tiene handler de click).
        let outcome = feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        assert_eq!(*log.borrow(), ["enter a".to_string()]);
        assert!(outcome.repaint && outcome.cursor_changed);
        assert_eq!(input.cursor_icon(), CursorIcon::Pointer);
        assert_eq!(input.hover(), Some(a));

        // Mover DENTRO de A: sin eventos nuevos (ni repaint ni icono).
        let outcome = feed(&mut input, &mut tree, &cursor_moved(30.0, 60.0));
        assert_eq!(outcome, InputOutcome::NOTHING, "mismo objetivo → nada");
        assert_eq!(log.borrow().len(), 1);

        // Mover a B: leave(A) ANTES que enter(B) — orden DOM estándar.
        feed(&mut input, &mut tree, &cursor_moved(120.0, 50.0));
        let expected = [
            "enter a".to_string(),
            "leave a".to_string(),
            "enter b".to_string(),
        ];
        assert_eq!(*log.borrow(), expected, "leave(A) precede a enter(B)");
        // B tiene handlers de HOVER pero ni click ni scroll: NO interactivo
        // → cursor Default otra vez (transición Pointer → Default).
        assert_eq!(input.cursor_icon(), CursorIcon::Default);
        assert_eq!(input.hover(), Some(b));

        // CursorLeft: leave(B) y hover vacío. El icono YA era Default (B no
        // es interactivo): repaint sí, cambio de cursor NO.
        let outcome = feed(&mut input, &mut tree, &cursor_left());
        assert_eq!(log.borrow().last().map(String::as_str), Some("leave b"));
        assert!(outcome.repaint);
        assert!(
            !outcome.cursor_changed,
            "Default → Default no reporta cambio"
        );
        assert_eq!(input.hover(), None);
        assert_eq!(input.cursor_icon(), CursorIcon::Default);

        // Re-entrar: CursorEntered recalcula con la posición conocida.
        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        assert_eq!(log.borrow().last().map(String::as_str), Some("enter a"));
    }

    // ------------------------------------------------------------------
    // H5. Wheel: cadena hasta el scrolleable bajo el cursor; signo (y>0 =
    //     arriba = offset baja); clamp al max; no-op sin scrolleable; el
    //     scroll del wheel NUNCA pide re-layout.
    // ------------------------------------------------------------------
    #[test]
    fn wheel_scrolls_nearest_scrollable_and_respects_sign_and_clamp() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        // Header fijo de 100 (el punto sobre el header NO scrollea nada).
        tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        // Lista scrolleable 400×200 (y=100..300) con 4 items de 100
        // (content 400 → max 200). Column: los items apilan en Y.
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..4 {
            tree.create_widget(
                Some(list),
                Style {
                    size: taffy::Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::Solid { color: [1.0; 4] },
            );
        }
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(list), [0.0, 200.0]);

        let mut input = InputState::new();

        // Punto sobre un item de la lista (y=150 ∈ lista 100..300) → la
        // cadena item→list scrollea la LISTA.
        feed(&mut input, &mut tree, &cursor_moved(200.0, 150.0));
        // LineDelta y=1.0 (scroll arriba) → offset −48 → clamp a 0 (ya 0):
        // sin cambio efectivo → sin repaint.
        let outcome = feed(&mut input, &mut tree, &wheel_lines(1.0));
        assert_eq!(tree.scroll_offset(list), [0.0, 0.0], "clamp a 0 en el tope");
        assert_eq!(outcome, InputOutcome::NOTHING);

        // y=−2.0 (scroll abajo) → offset 0 + 2·48 = 96, con repaint.
        let outcome = feed(&mut input, &mut tree, &wheel_lines(-2.0));
        assert_eq!(tree.scroll_offset(list), [0.0, 96.0]);
        assert!(outcome.repaint && !outcome.cursor_changed);

        // Delta grande hacia abajo: el clamp superior absorbe el exceso.
        feed(&mut input, &mut tree, &wheel_lines(-100.0));
        assert_eq!(tree.scroll_offset(list), [0.0, 200.0], "clamp a max");

        // Ya en el tope, seguir scrolleando abajo no repinta.
        let outcome = feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "sin cambio efectivo → sin repaint"
        );

        // Contrato §1: el scroll por wheel jamás pide re-layout.
        assert!(!tree.needs_layout(vp()));

        // Punto sobre el header (sin scrolleable en su cadena) → no-op.
        feed(&mut input, &mut tree, &cursor_moved(200.0, 50.0));
        let outcome = feed(&mut input, &mut tree, &wheel_lines(-3.0));
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "sin contenedor scrolleable bajo el cursor → no-op"
        );
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 200.0],
            "la lista no se movió"
        );
    }

    #[test]
    fn wheel_cancels_smooth_scroll_of_its_target() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..4 {
            tree.create_widget(
                Some(list),
                Style {
                    size: taffy::Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::Solid { color: [1.0; 4] },
            );
        }
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        let now = std::time::Instant::now();
        tree.set_clock_now(now);
        tree.scroll_to_with_behavior(list, [0.0, 200.0], crate::tree::ScrollBehavior::Smooth);
        assert_eq!(tree.scroll_offset(list), [0.0, 0.0]);

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(200.0, 150.0));
        let outcome = feed(&mut input, &mut tree, &wheel_lines(1.0));
        assert_eq!(outcome, InputOutcome::NOTHING);
        assert_eq!(
            tree.next_animation_deadline(),
            None,
            "la rueda canceló el smooth"
        );
        let later = now + std::time::Duration::from_millis(250);
        tree.set_clock_now(later);
        assert!(!tree.advance_animations(later));
        assert_eq!(tree.scroll_offset(list), [0.0, 0.0]);
    }

    #[test]
    fn wheel_at_boundary_does_not_cancel_snap_smooth_in_flight() {
        use crate::tree::{ScrollSnapAlign, ScrollSnapStrictness, ScrollSnapType};

        let (mut tree, _root, list, items) = scroll_list();
        tree.set_scroll_snap_type(list, ScrollSnapType::Y(ScrollSnapStrictness::Mandatory));
        // Solo item1+ tienen punto de snap: desde offset 0 el destino es 100.
        for item in items.iter().skip(1) {
            tree.set_scroll_snap_align(*item, [ScrollSnapAlign::None, ScrollSnapAlign::Start]);
        }
        let t0 = std::time::Instant::now();
        tree.set_clock_now(t0);
        assert!(tree.start_scroll_snap_at(list, [0.0; 2], t0));
        assert_eq!(tree.scroll_offset(list), [0.0, 0.0], "aún sin tick");

        // Rueda hacia arriba en el tope: has_room = false, applied = 0.
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(100.0, 100.0));
        feed(&mut input, &mut tree, &wheel_lines(1.0));
        assert!(
            tree.next_animation_deadline().is_some(),
            "un evento residual sin recorrido no cancela el snap en vuelo"
        );

        let end = t0 + std::time::Duration::from_millis(400);
        tree.set_clock_now(end);
        let _ = tree.advance_animations(end);
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 100.0],
            "el snap completa su punto"
        );
    }

    // ------------------------------------------------------------------
    // H6. Hit-test con scroll activo: punto sobre item desplazado pega al
    //     item correcto; punto en zona de clip vacía NO pega a hijos
    //     desbordados (cae en lo que haya debajo: la raíz).
    // ------------------------------------------------------------------
    #[test]
    fn hit_test_maps_cursor_through_scroll_offsets_and_clips() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        // Lista 200×200 en la esquina (0,0) de una viewport 400×300: debajo
        // de la lista queda zona "vacía" de la raíz para probar el clip.
        // Column: los items apilan en Y (content 500 → scroll_max [0, 300]).
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let items: Vec<WidgetId> = (0..5)
            .map(|_| {
                tree.create_widget(
                    Some(list),
                    Style {
                        size: taffy::Size {
                            width: percent(1.0),
                            height: length(100.0),
                        },
                        flex_shrink: 0.0,
                        ..Style::default()
                    },
                    Paint::None,
                )
            })
            .collect();
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(
            tree.scroll_max(list),
            [0.0, 300.0],
            "content 500 − viewport 200"
        );

        // Offset 0: los items pintan en y=0..500 pero el clip corta en y=200.
        assert_eq!(hit_test(&tree, VIEWPORT, [100.0, 50.0]), Some(items[0]));
        assert_eq!(hit_test(&tree, VIEWPORT, [100.0, 150.0]), Some(items[1]));
        // ZONA DE CLIP VACÍA: el punto (100, 250) caería en items[2] pintado
        // (200..300) SIN clip; CON clip cae fuera del viewport del scroll →
        // pega a la RAÍZ (la zona vacía de debajo), jamás al item desbordado.
        assert_eq!(
            hit_test(&tree, VIEWPORT, [100.0, 250.0]),
            Some(root),
            "punto fuera del viewport del scroll NO pega al hijo desbordado"
        );

        // Scroll a 100: item2 pinta en 0..100, item3 en 100..200, item4 en
        // 200..300 (clipped), item1 en −100..0 (clipped). El punto sobre el
        // item DESPLAZADO pega al item CORRECTO.
        tree.set_scroll_offset(list, [0.0, 100.0]);
        assert_eq!(
            hit_test(&tree, VIEWPORT, [100.0, 50.0]),
            Some(items[1]),
            "el item desplazado al viewport pega donde se PINTA"
        );
        assert_eq!(hit_test(&tree, VIEWPORT, [100.0, 150.0]), Some(items[2]));
        assert_eq!(
            hit_test(&tree, VIEWPORT, [100.0, 250.0]),
            Some(root),
            "item4 pintado en 200..300 sigue cortado por el clip"
        );

        // Scroll al fondo (max 300): item4 pinta en 0..100, item5 en 100..200.
        tree.set_scroll_offset(list, [0.0, 300.0]);
        assert_eq!(hit_test(&tree, VIEWPORT, [100.0, 10.0]), Some(items[3]));
        assert_eq!(hit_test(&tree, VIEWPORT, [100.0, 150.0]), Some(items[4]));
    }

    // ------------------------------------------------------------------
    // W5a / S0. Escape de clip en hit-testing: un widget marcado es
    //     hitable fuera del content box de su scroller inmediato, pero
    //     sigue limitado por los scrollers externos; el no marcado no.
    // ------------------------------------------------------------------

    /// Raíz → lista 200×100 scrolleable → spacer 200×150 → `unmarked` y
    /// `marked`, dos cajas 20×20 en y=150..170 e y=170..190 (fuera del
    /// content box [0, 0, 200, 100]). Todos los paints son `None`: el
    /// hit-test no depende del paint.
    fn scroll_escape_hit_tree() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let cell = |tree: &mut WidgetTree, width: f32, height: f32, paint: Paint| {
            tree.create_widget(
                Some(list),
                Style {
                    size: taffy::Size {
                        width: length(width),
                        height: length(height),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                paint,
            )
        };
        cell(&mut tree, 200.0, 150.0, Paint::None);
        let unmarked = cell(&mut tree, 20.0, 20.0, Paint::None);
        let marked = cell(&mut tree, 20.0, 20.0, Paint::None);
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        (tree, root, unmarked, marked)
    }

    #[test]
    fn hit_test_scroll_clip_escape_outside_scroller_content_box() {
        let (mut tree, root, unmarked, marked) = scroll_escape_hit_tree();

        // Sin marcar, el punto cae en la zona clipeada: no pega al hijo, cae
        // a la raíz (la lista 0..100 tampoco contiene y=155).
        assert_eq!(hit_test(&tree, VIEWPORT, [5.0, 155.0]), Some(root));
        tree.set_scroll_clip_escape(unmarked, true);
        assert_eq!(
            hit_test(&tree, VIEWPORT, [5.0, 155.0]),
            Some(unmarked),
            "marcado: hitable fuera del content box inmediato"
        );

        // Segundo widget: mismo contrato independiente del primero.
        assert_eq!(hit_test(&tree, VIEWPORT, [5.0, 175.0]), Some(root));
        tree.set_scroll_clip_escape(marked, true);
        assert_eq!(hit_test(&tree, VIEWPORT, [5.0, 175.0]), Some(marked));
    }

    /// Un clip NORMAL vacío (viewport de scroller 0) poda el subárbol en el
    /// hit-test: un descendiente marcado no es hitable aunque su caja
    /// contenga el punto.
    #[test]
    fn hit_test_scroll_clip_escape_does_not_revive_descendants_of_empty_clip() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(0.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let marked = tree.create_widget(
            Some(list),
            Style {
                size: taffy::Size {
                    width: length(20.0),
                    height: length(20.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.layout(list).map(|l| l.size.height), Some(0.0));
        assert_eq!(tree.layout(marked).map(|l| l.size.height), Some(20.0));
        tree.set_scroll_clip_escape(marked, true);

        // El punto cae dentro de la caja del marcado, pero el clip normal del
        // subárbol es vacío: no se desciende y el hit cae a la raíz.
        assert_eq!(hit_test(&tree, VIEWPORT, [5.0, 5.0]), Some(root));
    }

    /// Raíz → outer 400×200 scrolleable → inner 400×100 scrolleable →
    /// spacer 120 + handle 20 (y=120..140, fuera del inner y dentro del
    /// outer) + spacer 120 + handle 20 (y=260..280, fuera de ambos).
    fn nested_scroll_escape_hit_tree() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let outer = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(400.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let inner = tree.create_widget(
            Some(outer),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(400.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let cell = |tree: &mut WidgetTree, width: f32, height: f32| {
            tree.create_widget(
                Some(inner),
                Style {
                    size: taffy::Size {
                        width: length(width),
                        height: length(height),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            )
        };
        cell(&mut tree, 400.0, 120.0);
        let visible = cell(&mut tree, 20.0, 20.0);
        cell(&mut tree, 400.0, 120.0);
        let outer_clipped = cell(&mut tree, 20.0, 20.0);
        tree.set_scrollable(outer, true);
        tree.set_scrollable(inner, true);
        assert!(tree.compute_layout(root, vp()));
        (tree, root, visible, outer_clipped)
    }

    #[test]
    fn hit_test_scroll_clip_escape_still_limited_by_outer_scroller() {
        let (mut tree, root, visible, outer_clipped) = nested_scroll_escape_hit_tree();
        tree.set_scroll_clip_escape(visible, true);
        tree.set_scroll_clip_escape(outer_clipped, true);

        // Escapa del inner (clip de entrada = content box del outer) → hit.
        assert_eq!(hit_test(&tree, VIEWPORT, [5.0, 125.0]), Some(visible));
        // No puede escapar del outer: el clip de entrada lo recorta y el
        // punto cae a la raíz.
        assert_eq!(hit_test(&tree, VIEWPORT, [5.0, 265.0]), Some(root));
    }

    // ------------------------------------------------------------------
    // H7. Eventos que no son de input se ignoran; reset() limpia sin
    //     invocar handlers.
    // ------------------------------------------------------------------
    #[test]
    fn non_input_events_are_ignored_and_reset_does_not_invoke_handlers() {
        let (mut tree, _root, a, _b) = overlap_tree();
        let entered = Rc::new(RefCell::new(0u32));
        let entered_handle = entered.clone();
        tree.set_on_hover_enter(
            a,
            Box::new(move |_tree, _id| {
                *entered_handle.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        // Evento no-input: RedrawRequested → NOTHING (no toca el estado).
        let outcome = feed(&mut input, &mut tree, &WindowEvent::RedrawRequested);
        assert_eq!(outcome, InputOutcome::NOTHING);
        assert_eq!(input.hover(), None);
        assert_eq!(*entered.borrow(), 0);

        // Hover normal, luego reset(): limpia SIN leave handler.
        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        assert_eq!(input.hover(), Some(a));
        assert_eq!(*entered.borrow(), 1);
        input.reset();
        assert_eq!(input.hover(), None);
        assert_eq!(tree.focused(), None);
        assert_eq!(input.cursor_position(), None);
        assert_eq!(*entered.borrow(), 1, "reset NO invoca handlers");
    }

    // ------------------------------------------------------------------
    // H8. CursorMoved convierte físico→lógico con el scale factor (2x).
    // ------------------------------------------------------------------
    #[test]
    fn cursor_position_converts_physical_to_logical_with_scale() {
        let (mut tree, _root, a, b) = overlap_tree();
        let mut input = InputState::new();

        // Físico (50, 100) a escala 2 → lógico (25, 50) → cae en A.
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &cursor_moved(50.0, 100.0), 2.0);
        assert_eq!(input.cursor_position(), Some([25.0, 50.0]));
        assert_eq!(input.hover(), Some(a));
        assert!(outcome.repaint);

        // Físico (240, 100) a escala 2 → lógico (120, 50) → SOLO B cubre
        // esa zona (A acaba en x=100).
        input.handle_window_event(&mut tree, VIEWPORT, &cursor_moved(240.0, 100.0), 2.0);
        assert_eq!(input.cursor_position(), Some([120.0, 50.0]));
        assert_eq!(input.hover(), Some(b));

        // CONTRASTE con el mismo evento físico a escala 1: lógico directo
        // (240, 100) — fuera de A (0..100) y de B (50..150) → la RAÍZ.
        let (mut tree1, root1, _a1, _b1) = overlap_tree();
        let mut input1 = InputState::new();
        input1.handle_window_event(&mut tree1, VIEWPORT, &cursor_moved(240.0, 100.0), 1.0);
        assert_eq!(input1.cursor_position(), Some([240.0, 100.0]));
        assert_eq!(input1.hover(), Some(root1));
    }

    // ------------------------------------------------------------------
    // Helpers de las baterías H9–H15.
    // ------------------------------------------------------------------

    /// Evento de wheel en `PixelDelta` (px FÍSICOS, touchpad).
    fn wheel_pixels(x: f64, y: f64) -> WindowEvent {
        WindowEvent::MouseWheel {
            device_id: DeviceId::dummy(),
            delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y)),
            phase: TouchPhase::Moved,
        }
    }

    fn press_right() -> WindowEvent {
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Right,
        }
    }

    fn release_right() -> WindowEvent {
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Released,
            button: MouseButton::Right,
        }
    }

    /// Lista scrolleable estándar de interacción: raíz + lista 200×200 en
    /// (0,0) (columna) con 5 items de 100 (content 500 → max 300).
    /// Items Paint::None (hittables, sin pintar).
    fn scroll_list() -> (WidgetTree, WidgetId, WidgetId, Vec<WidgetId>) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let items: Vec<WidgetId> = (0..5)
            .map(|_| {
                tree.create_widget(
                    Some(list),
                    Style {
                        size: taffy::Size {
                            width: percent(1.0),
                            height: length(100.0),
                        },
                        flex_shrink: 0.0,
                        ..Style::default()
                    },
                    Paint::None,
                )
            })
            .collect();
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(list), [0.0, 300.0]);
        (tree, root, list, items)
    }

    /// Lista scrolleable HORIZONTAL (espejo en X de [`scroll_list`]): raíz +
    /// fila 200×200 en (0,0) con 5 items de 100 de ancho (content 500 →
    /// max [300, 0]). Items Paint::None (hittables, sin pintar).
    fn scroll_row() -> (WidgetTree, WidgetId, WidgetId, Vec<WidgetId>) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let row = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Row,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let items: Vec<WidgetId> = (0..5)
            .map(|_| {
                tree.create_widget(
                    Some(row),
                    Style {
                        size: taffy::Size {
                            width: length(100.0),
                            height: percent(1.0),
                        },
                        flex_shrink: 0.0,
                        ..Style::default()
                    },
                    Paint::None,
                )
            })
            .collect();
        tree.set_scrollable(row, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(row), [300.0, 0.0]);
        (tree, root, row, items)
    }

    /// Scroll anidado de doble nivel: raíz 400×400 → outer 400×150
    /// scrolleable (columna) con [inner 400×150 scrolleable (columna, items
    /// de 100×2), tail 400×150]. Geometría con offsets 0:
    /// * inner en y=0..150 (items en y=0..100 y 100..200; el item2 clipeado
    ///   por el viewport del inner a 100..150),
    /// * tail en y=150..300 (desborda el box del outer → clipeado por su
    ///   viewport 0..150).
    /// * max: outer 150 (content 300 − viewport 150), inner 50 (200 − 150).
    fn nested_scroll() -> (
        WidgetTree,
        WidgetId,
        WidgetId,
        WidgetId,
        [WidgetId; 2],
        WidgetId,
    ) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let outer = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(400.0),
                    height: length(150.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let inner = tree.create_widget(
            Some(outer),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(400.0),
                    height: length(150.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let items: [WidgetId; 2] = [0, 1].map(|_| {
            tree.create_widget(
                Some(inner),
                Style {
                    size: taffy::Size {
                        width: length(400.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            )
        });
        let tail = tree.create_widget(
            Some(outer),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(150.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(outer, true);
        tree.set_scrollable(inner, true);
        assert!(tree.compute_layout(
            root,
            taffy::Size {
                width: 400.0,
                height: 400.0
            }
        ));
        assert_eq!(tree.scroll_max(outer), [0.0, 150.0]);
        assert_eq!(tree.scroll_max(inner), [0.0, 50.0]);
        (tree, root, outer, inner, items, tail)
    }

    // ------------------------------------------------------------------
    // H9. INVARIANTES DE VIDA del InputState: un widget hovereado /
    //     presionado / enfocado que es REMOVIDO POR CÓDIGO entre eventos
    //     jamás colga un id obsoleto en una invocación: el release sobre él
    //     NO invoca nada (ni pánica), el hover se recalcula SIN invocar el
    //     leave de un muerto, y el FOCO (que vive en el WidgetTree) nunca se
    //     desreferencia desde el input: el siguiente press lo SOBREESCRIBE
    //     con un id vivo — contrato: "limpiarse O no paniquear".
    // ------------------------------------------------------------------
    #[test]
    fn removed_widget_between_events_keeps_input_state_safe() {
        let (mut tree, root, a, _b) = overlap_tree();
        tree.set_focusable(root, true);
        tree.set_focusable(a, true);
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let enters = Rc::new(RefCell::new(0u32));
        let enters_in = enters.clone();
        tree.set_on_hover_enter(
            a,
            Box::new(move |_tree, _id| {
                *enters_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        // Hover + press sobre A, y remove(A) POR CÓDIGO (una lista que se
        // recicla, un elemento que expira...): el estado del input quedó con
        // hover/press = A (y el foco del árbol = A), ahora obsoleto.
        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(input.hover(), Some(a));
        assert_eq!(tree.focused(), Some(a));
        tree.remove(a);
        assert!(!tree.contains(a));

        // Release SIN mover el cursor: el hit-test ya no puede devolver A →
        // NO hay click ni pánico por id obsoleto.
        let outcome = feed(&mut input, &mut tree, &release());
        assert_eq!(outcome, InputOutcome::NOTHING);
        assert_eq!(*clicks.borrow(), 0);
        // `pressed` quedó consumido: un segundo release es no-op.
        assert_eq!(
            feed(&mut input, &mut tree, &release()),
            InputOutcome::NOTHING
        );

        // CursorMoved sobre la zona donde ESTABA A: hit-test fresco → la
        // raíz; el leave de A se SALTA (id muerto) sin pánico, y el estado
        // de hover queda coherente con el árbol vivo.
        let outcome = feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        assert!(outcome.repaint, "cambio de hover A(muerto) → raíz");
        assert_eq!(input.hover(), Some(root));
        assert_eq!(
            *enters.borrow(),
            1,
            "solo el enter original: ni leave ni enter de un id muerto"
        );

        // El foco vive en el árbol (que decide qué hacer al remover el widget
        // enfocado); lo que importa aquí es que un press fresco lo
        // SOBREESCRIBE con un id vivo, sin pánico por el id histórico.
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), Some(root), "press fresco sobreescribe");
        feed(&mut input, &mut tree, &release());

        // Right sin handler de menú contextual en la cadena: sin efecto, y sin
        // dejar `pressed` residual (un release Left posterior no dispara nada).
        feed(&mut input, &mut tree, &press_right());
        assert_eq!(
            feed(&mut input, &mut tree, &release_right()),
            InputOutcome::NOTHING
        );
        assert_eq!(
            feed(&mut input, &mut tree, &release()),
            InputOutcome::NOTHING
        );
        assert_eq!(*clicks.borrow(), 0);
    }

    // ------------------------------------------------------------------
    // H10. SEMÁNTICA DE CLICK CON SCROLL INTERMEDIO (lockeada): el release
    //     re-hit-testea la geometría ACTUAL. Si el scroll movió el widget
    //     presionado fuera de bajo el cursor → NO hay click (ni para el que
    //     entró bajo el cursor); si el mismo widget VUELVE bajo el cursor
    //     (scroll de ida y vuelta) → SÍ hay click. "El click es sobre lo que
    //     está bajo el cursor al soltar": la estándar y la que implementa
    //     `handle_release` (hit-test fresco contra `pressed`).
    // ------------------------------------------------------------------
    #[test]
    fn click_with_intermediate_scroll_re_hit_tests_at_release() {
        let (mut tree, _root, list, items) = scroll_list();
        let count0 = Rc::new(RefCell::new(0u32));
        let count0_in = count0.clone();
        tree.set_on_click(
            items[0],
            Box::new(move |_tree, _id| {
                *count0_in.borrow_mut() += 1;
            }),
        );
        let count1 = Rc::new(RefCell::new(0u32));
        let count1_in = count1.clone();
        tree.set_on_click(
            items[1],
            Box::new(move |_tree, _id| {
                *count1_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        // Press sobre items[0] (cursor 100,50) + scroll de 100 (items[1]
        // queda bajo el cursor) + release → click para NADIE: el widget
        // presionado se movió fuera de bajo el cursor y el que entró no fue
        // el presionado.
        feed(&mut input, &mut tree, &cursor_moved(100.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.scroll_offset(list), [0.0, 0.0]);
        tree.set_scroll_offset(list, [0.0, 100.0]);
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            *count0.borrow(),
            0,
            "el widget presionado se movió bajo el cursor → sin click"
        );
        assert_eq!(
            *count1.borrow(),
            0,
            "el que entró bajo el cursor NO hereda el click"
        );

        // Re-press + release SIN scroll: ahora sí, click sobre items[1]
        // (el que está bajo el cursor en ambos extremos).
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &release());
        assert_eq!(*count1.borrow(), 1);

        // Ida y vuelta: con items[0] bajo el cursor (offset 0 otra vez),
        // press, scroll lejos y de vuelta a offset 0, release → click sobre
        // items[0]: el release compara contra la geometría vigente, y ahí
        // el MISMO widget vuelve a estar debajo.
        tree.set_scroll_offset(list, [0.0, 0.0]);
        feed(&mut input, &mut tree, &press());
        tree.set_scroll_offset(list, [0.0, 200.0]);
        tree.set_scroll_offset(list, [0.0, 0.0]);
        feed(&mut input, &mut tree, &release());
        assert_eq!(*count0.borrow(), 1, "el mismo widget de vuelta → click");
        assert_eq!(*count1.borrow(), 1, "y sin clicks fantasma en items[1]");
    }

    // ------------------------------------------------------------------
    // H11. MUTACIÓN DESDE EL PROPIO HANDLER DE HOVER: enter de A que muta a
    //     B (set_paint solo-color → paint_dirty, NO layout_dirty) → sin
    //     pánico, repaint true, el paint llegó al árbol; moverse dentro de A
    //     no re-invoca nada; un leave que REMUEVE al propio widget y un
    //     enter que se remueve a sí mismo tampoco pánican (guard
    //     take→call→restore + filtro de ids muertos) y el hover se auto-sana
    //     en el siguiente movimiento.
    // ------------------------------------------------------------------
    #[test]
    fn hover_handlers_mutating_the_tree_are_safe_and_coherent() {
        let (mut tree, root, a, b) = overlap_tree();
        let vp = vp();
        assert!(tree.compute_layout(root, vp));
        let mut scene = crate::scene::Scene::new();
        tree.build_scene(&mut scene);
        assert!(
            !tree.needs_layout(vp) && !tree.needs_scene(),
            "estado estable"
        );

        let enters_a = Rc::new(RefCell::new(0u32));
        let enters_a_in = enters_a.clone();
        tree.set_on_hover_enter(
            a,
            Box::new(move |tree, _id| {
                *enters_a_in.borrow_mut() += 1;
                // Muta a OTRO widget: highlight solo-color del "vecino".
                tree.set_paint(
                    b,
                    Paint::Solid {
                        color: [0.0, 0.0, 1.0, 1.0],
                    },
                );
            }),
        );
        // El leave de A se REMUEVE A SÍ MISMO (patrón legítimo de UI).
        let leaves_a = Rc::new(RefCell::new(0u32));
        let leaves_a_in = leaves_a.clone();
        tree.set_on_hover_leave(
            a,
            Box::new(move |tree, id| {
                *leaves_a_in.borrow_mut() += 1;
                tree.remove(id);
            }),
        );
        let mut input = InputState::new();

        // Entrar a A: el handler corrió, mutó a B y reporta repaint.
        let outcome = feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        assert_eq!(*enters_a.borrow(), 1);
        assert!(outcome.repaint);
        assert_eq!(
            *tree.paint(b),
            Paint::Solid {
                color: [0.0, 0.0, 1.0, 1.0],
            },
            "la mutación del handler llegó al árbol"
        );
        assert!(
            !tree.needs_layout(vp),
            "set_paint solo-color del handler NO pide re-layout"
        );
        assert!(
            tree.needs_scene(),
            "pero SÍ re-empaqueta la escena (paint_dirty)"
        );

        // Moverse DENTRO de A: mismo objetivo → nada nuevo (el handler no
        // se re-invoca y el estado ya está reportado).
        assert_eq!(
            feed(&mut input, &mut tree, &cursor_moved(30.0, 60.0)),
            InputOutcome::NOTHING
        );
        assert_eq!(*enters_a.borrow(), 1);

        // Salir de A: leave(a) REMUEVE a A dentro del propio handler → el
        // guard no intenta restaurar el handler de un id muerto: sin pánico.
        feed(&mut input, &mut tree, &cursor_moved(300.0, 50.0));
        assert_eq!(*leaves_a.borrow(), 1);
        assert!(!tree.contains(a));
        assert_eq!(
            input.hover(),
            Some(root),
            "el hover queda en el objetivo vivo"
        );

        // Enter que se remueve a sí mismo: hover sobre B cuyo enter se
        // borra; el hover queda con el id muerto SOLO hasta el siguiente
        // movimiento (que lo sana sin invocar leave de un muerto).
        let enters_b = Rc::new(RefCell::new(0u32));
        let enters_b_in = enters_b.clone();
        tree.set_on_hover_enter(
            b,
            Box::new(move |tree, id| {
                *enters_b_in.borrow_mut() += 1;
                tree.remove(id);
            }),
        );
        feed(&mut input, &mut tree, &cursor_moved(120.0, 50.0));
        assert_eq!(*enters_b.borrow(), 1);
        assert!(!tree.contains(b));
        feed(&mut input, &mut tree, &cursor_moved(300.0, 50.0));
        assert_eq!(
            input.hover(),
            Some(root),
            "el hover muerto se auto-sana en el siguiente evento"
        );
    }

    // ------------------------------------------------------------------
    // H12. SCROLL ANIDADO: (a) el hit-test mapea el cursor por los offsets
    //     de AMBOS contenedores y respeta el clip INTERSECTADO (un punto
    //     que sin mapping pegaría a un hijo desplazado pega a lo que se
    //     pintó ahí; un punto sobre zona clipeada vacía pega a la raíz,
    //     jamás a un hijo desbordado); (b) la rueda sube la cadena hasta el
    //     PRIMER scrolleable: sobre un item del inner scrollea el inner, y
    //     sobre un hijo directo del outer (no scrolleable) scrollea el
    //     outer — nunca los dos a la vez.
    // ------------------------------------------------------------------
    #[test]
    fn nested_scroll_hit_test_maps_offsets_and_wheel_picks_nearest_container() {
        let (mut tree, root, outer, inner, items, tail) = nested_scroll();
        let mut input = InputState::new();

        // --- (a1) offsets 0: item2 (y 100..200) visible solo en 100..150 a
        // través del clip del outer; el punto (200,120) pega al item2.
        assert_eq!(hit_test(&tree, VIEWPORT, [200.0, 120.0]), Some(items[1]));
        // Zona clipeada vacía: el punto (200,200) caería en el tail
        // desbordado SIN clip; CON clip pega a la RAÍZ.
        assert_eq!(
            hit_test(&tree, VIEWPORT, [200.0, 200.0]),
            Some(root),
            "punto fuera del viewport del outer NO pega al hijo desbordado"
        );

        // --- (a2) scroll del INNER (50): los items se trasladan −50 y el
        // punto pega donde se PINTAN (item1 en −50..50, item2 en 50..150).
        tree.set_scroll_offset(inner, [0.0, 50.0]);
        assert_eq!(hit_test(&tree, VIEWPORT, [200.0, 25.0]), Some(items[0]));
        assert_eq!(hit_test(&tree, VIEWPORT, [200.0, 120.0]), Some(items[1]));

        // --- (a3) scroll del OUTER al fondo (150): el inner queda fuera de
        // su viewport (clip vacío) y el tail entra trasladado a 0..150.
        // El punto (200,120) — que SIN mapping pegaría a items[1] — pega al
        // TAIL (lo que realmente se pintó ahí).
        tree.set_scroll_offset(outer, [0.0, 150.0]);
        assert_eq!(
            hit_test(&tree, VIEWPORT, [200.0, 120.0]),
            Some(tail),
            "el cursor se mapea por el offset del outer: el item movido fuera NO pega"
        );
        assert_eq!(hit_test(&tree, VIEWPORT, [200.0, 50.0]), Some(tail));

        // --- (b) Rueda sobre un item del inner: la cadena item→inner para
        // en el INNER (el primer scrolleable), el outer NO se mueve.
        tree.set_scroll_offset(outer, [0.0, 0.0]);
        tree.set_scroll_offset(inner, [0.0, 0.0]);
        feed(&mut input, &mut tree, &cursor_moved(200.0, 120.0));
        let outcome = feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(tree.scroll_offset(inner), [0.0, 48.0], "scrollea el inner");
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "el outer NO se movió"
        );
        assert!(outcome.repaint);

        // 1E D5: el inner consume 2 px hasta su tope y el remanente (46)
        // continúa al outer en el MISMO evento (antes no había cascada).
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(tree.scroll_offset(inner), [0.0, 50.0]);
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 46.0],
            "el remanente del inner pasa al outer"
        );

        // Rueda sobre el tail (hijo DIRECTO del outer, no scrolleable): la
        // cadena sube y scrollea el OUTER, no el inner.
        tree.set_scroll_offset(outer, [0.0, 150.0]); // trae el tail al viewport
        feed(&mut input, &mut tree, &cursor_moved(200.0, 50.0));
        assert_eq!(input.hover(), Some(tail), "el cursor está sobre el tail");
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(tree.scroll_offset(inner), [0.0, 50.0], "el inner intacto");
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 150.0],
            "clamp: ya estaba al fondo"
        );
        tree.set_scroll_offset(outer, [0.0, 100.0]);
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 148.0],
            "con recorrido disponible el outer scrollea 48"
        );
    }

    // ------------------------------------------------------------------
    // 1E D5. RUEDA ENCADENADA por eje: consumo total en el interno,
    // remanente al outer, scrollers sin overflow o en su tope que no
    // bloquean, ejes independientes, nodo destruido durante el routing y
    // pan táctil que conserva su latch (sin chaining).
    // ------------------------------------------------------------------
    #[test]
    fn wheel_chain_1e_inner_consumes_fully() {
        let (mut tree, _root, outer, inner, _items, _tail) = nested_scroll();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(200.0, 50.0));
        let outcome = feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(tree.scroll_offset(inner), [0.0, 48.0]);
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "el interno absorbe todo: el outer no se toca"
        );
        assert!(outcome.repaint);
    }

    #[test]
    fn wheel_chain_1e_partial_remaining_goes_to_outer() {
        let (mut tree, _root, outer, inner, _items, _tail) = nested_scroll();
        tree.set_scroll_offset(inner, [0.0, 48.0]);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(200.0, 50.0));
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            tree.scroll_offset(inner),
            [0.0, 50.0],
            "el interno consume los 2 px que le quedan"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 46.0],
            "el remanente (48 − 2) sigue al outer"
        );
    }

    #[test]
    fn wheel_chain_1e_inner_without_overflow_does_not_block() {
        let (mut tree, outer, inner, _items) = nested_horizontal_inner_vertical_outer();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        let outcome = feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            tree.scroll_offset(inner),
            [0.0, 0.0],
            "el inner no desborda Y: no consume"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 48.0],
            "el eje Y salta el inner y scrollea el outer"
        );
        assert!(outcome.repaint);
    }

    #[test]
    fn wheel_chain_1e_inner_at_limit_passes_all_to_outer() {
        let (mut tree, _root, outer, inner, _items, _tail) = nested_scroll();
        tree.set_scroll_offset(inner, [0.0, 50.0]);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(200.0, 100.0));
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            tree.scroll_offset(inner),
            [0.0, 50.0],
            "el inner ya estaba en su tope"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 48.0],
            "todo el delta pasa al outer"
        );
    }

    #[test]
    fn wheel_chain_1e_axes_independent_policies() {
        let (mut tree, outer, inner, _items) = nested_horizontal_inner_vertical_outer();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &wheel_lines_xy(-1.0, -1.0));
        assert_eq!(
            tree.scroll_offset(inner),
            [48.0, 0.0],
            "el eje X va al inner (solo X)"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 48.0],
            "el eje Y va al outer (solo Y), sin doble aplicación"
        );
    }

    #[test]
    fn wheel_chain_1e_over_scrollbar_routes_to_target() {
        let mut tree = WidgetTree::new();
        // ROOT scrolleable (ancestro ajeno) → panel → target con su barra.
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(400.0),
                    height: length(150.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(root, true);
        let panel = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let target = tree.create_widget(
            Some(panel),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: percent(1.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(target, true);
        for _ in 0..4 {
            tree.create_widget(
                Some(target),
                Style {
                    size: taffy::Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
        // Cola que garantiza overflow REAL del root ajeno, independiente de
        // cómo resuelva taffy su altura como raíz (150 fija vs viewport 300).
        tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let bar = crate::scrollbar::ScrollBar::attach(
            &mut tree,
            panel,
            target,
            crate::scrollbar::Orientation::Vertical,
            crate::scrollbar::ScrollBarOpts::default(),
        );
        let (track, thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        // `sync` escribe tamaño/posición del thumb; hace falta otro compute
        // para que `layout(thumb)` (y por tanto el hit-test) vea esa geometría.
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        let root_metrics = tree
            .scroll_metrics(root)
            .expect("el root ajeno tiene layout");
        assert!(
            root_metrics.max_offset[1] > 0.0,
            "precondición: root ajeno con overflow vertical real (métricas {root_metrics:?})"
        );
        assert_eq!(tree.scroll_max(target), [0.0, 200.0]);
        assert_eq!(
            tree.style(thumb).display,
            Display::Flex,
            "precondición: el thumb está visible"
        );

        let thumb_origin =
            crate::text_editor_common::absolute_origin(&tree, thumb).expect("thumb layoutado");
        let thumb_size = tree.layout(thumb).expect("thumb layoutado").size;
        let thumb_center = [
            thumb_origin[0] + thumb_size.width / 2.0,
            thumb_origin[1] + thumb_size.height / 2.0,
        ];
        let track_origin =
            crate::text_editor_common::absolute_origin(&tree, track).expect("track layoutado");
        let track_size = tree.layout(track).expect("track layoutado").size;
        let track_point = [
            track_origin[0] + track_size.width / 2.0,
            // Justo debajo del thumb (no en su borde) y dentro del viewport
            // recortado del root; el centro geométrico (150) cae en el borde
            // inferior del root cuando este mide 150.
            (track_origin[1] + thumb_size.height + 1.0).min(track_origin[1] + track_size.height),
        ];

        // Rueda sobre el THUMB: el proxy arranca en el target, no en el root.
        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(f64::from(thumb_center[0]), f64::from(thumb_center[1])),
        );
        assert_eq!(
            hit_test(&tree, VIEWPORT, thumb_center),
            Some(thumb),
            "fixture: el centro del thumb es hitable"
        );
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(tree.scroll_offset(target), [0.0, 48.0]);
        assert_eq!(
            tree.scroll_offset(root),
            [0.0, 0.0],
            "el ancestro ajeno no se mueve desde el thumb"
        );

        // Rueda sobre el TRACK (debajo del thumb): mismo target.
        assert_eq!(
            hit_test(&tree, VIEWPORT, track_point),
            Some(track),
            "fixture: el punto calculado cae en el track, fuera del thumb"
        );
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(f64::from(track_point[0]), f64::from(track_point[1])),
        );
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            tree.scroll_offset(target),
            [0.0, 96.0],
            "el track también es proxy del target"
        );
        assert_eq!(tree.scroll_offset(root), [0.0, 0.0]);
    }

    #[test]
    fn wheel_chain_1e_removed_inner_during_routing_is_safe() {
        let (mut tree, _root, outer, inner, _items, _tail) = nested_scroll();
        tree.set_scroll_offset(inner, [0.0, 48.0]);
        tree.set_on_scroll(
            inner,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                // El scroller se destruye a sí mismo a mitad del routing.
                if tree.contains(inner) {
                    tree.remove(inner);
                }
            }),
        );
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(200.0, 50.0));
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert!(!tree.contains(inner), "el callback eliminó el interno");
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 46.0],
            "el remanente sigue al outer sin pánico ni doble aplicación"
        );
    }

    #[test]
    fn wheel_chain_1e_touch_pan_keeps_latch_without_chaining() {
        let (mut tree, _root, outer, inner, _items, _tail) = nested_scroll();
        tree.set_scroll_offset(inner, [0.0, 50.0]);
        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 31, 200.0, 100.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 31, 200.0, 80.0),
        );
        assert_eq!(
            tree.scroll_offset(inner),
            [0.0, 50.0],
            "el pan se queda en el inner aunque esté en su tope"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "el latch táctil NO traspasa el remanente al outer"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 31, 200.0, 60.0),
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "los Moved siguientes siguen sin encadenar"
        );
    }

    // ------------------------------------------------------------------
    // H13. PixelDelta del wheel: px FÍSICOS → lógicos con el scale factor
    //     (misma convención que CursorMoved). Signo idéntico a LineDelta:
    //     y>0 = arriba = el offset DISMINUYE. Clamp al max absorbe sin
    //     repaint.
    // ------------------------------------------------------------------
    #[test]
    fn wheel_pixel_delta_divides_by_scale_and_respects_sign() {
        let (mut tree, _root, list, _items) = scroll_list();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(100.0, 50.0)); // sobre items[0]

        // PixelDelta(0, −96) FÍSICOS a escala 2 → −48 LÓGICOS → offset +48.
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, -96.0), 2.0);
        assert_eq!(tree.scroll_offset(list), [0.0, 48.0]);
        assert!(outcome.repaint && !outcome.cursor_changed);

        // PixelDelta(0, +48) físicos a escala 2 → +24 lógicos → offset baja
        // a 24 (y>0 = hacia arriba: MISMO signo que LineDelta).
        input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, 48.0), 2.0);
        assert_eq!(tree.scroll_offset(list), [0.0, 24.0]);

        // CONTRASTE: el mismo evento físico a escala 1 mueve el doble.
        input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, -48.0), 1.0);
        assert_eq!(tree.scroll_offset(list), [0.0, 72.0]);

        // Delta gigante hacia abajo → clamp al max (300); repetirlo no tiene
        // efecto visible → sin repaint (el clamp absorbe).
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, -1.0e6), 1.0);
        assert_eq!(tree.scroll_offset(list), [0.0, 300.0]);
        assert!(outcome.repaint);
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, -1.0e6), 1.0);
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "clamp absorbe → sin repaint"
        );
        // Y hacia arriba en el tope inferior (offset 300 no puede bajar de 0
        // con signo positivo): primero baja a 0 con repaint, luego absorbe.
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, 1.0e6), 1.0);
        assert_eq!(tree.scroll_offset(list), [0.0, 0.0]);
        assert!(outcome.repaint);
        assert_eq!(
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(0.0, 1.0e6), 1.0),
            InputOutcome::NOTHING
        );
    }

    // ------------------------------------------------------------------
    // H14. ANTI-SPAM DE HOVER: 100 movimientos DENTRO del mismo widget →
    //     0 repaints, 0 cambios de cursor, el enter SOLO en la transición
    //     inicial y ni un contador del árbol se mueve (solo las transiciones
    //     repaint: la CPU queda en 0% con la ventana quieta).
    // ------------------------------------------------------------------
    #[test]
    fn hundred_moves_inside_the_same_widget_repaint_nothing() {
        let (mut tree, _root, a, _b) = overlap_tree();
        tree.set_on_click(a, Box::new(|_, _| {})); // interactivo → Pointer
        let enters = Rc::new(RefCell::new(0u32));
        let enters_in = enters.clone();
        tree.set_on_hover_enter(
            a,
            Box::new(move |_tree, _id| {
                *enters_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        let outcome = feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        assert!(
            outcome.repaint && outcome.cursor_changed,
            "transición inicial"
        );
        assert_eq!(*enters.borrow(), 1);
        let revision = tree.revision();

        // 100 movimientos dentro de A (x < 50 para no pisar a B, que gana
        // por topmost desde x=50): mismo objetivo → NOTHING SIEMPRE.
        for i in 0..100u32 {
            let x = f64::from(5.0 + (i % 40) as f32);
            let y = f64::from(10.0 + (i % 280) as f32);
            let outcome = feed(&mut input, &mut tree, &cursor_moved(x, y));
            assert_eq!(
                outcome,
                InputOutcome::NOTHING,
                "movimiento {i} dentro del mismo widget no repinta"
            );
        }
        assert_eq!(*enters.borrow(), 1, "enter SOLO en la transición");
        assert_eq!(input.cursor_icon(), CursorIcon::Pointer);
        assert_eq!(input.hover(), Some(a));
        assert_eq!(
            tree.revision(),
            revision,
            "ni un contador del árbol se movió (hover sin transición ≠ mutación)"
        );
    }

    // ------------------------------------------------------------------
    // H15. on_click que se REMUEVE A SÍ MISMO (botón "cerrar"): el guard
    //     take→call→restore del árbol sobrevive — el handler corre UNA vez,
    //     no hay doble invocación ni pánico, el `pressed` ya se consumió y
    //     un press/release posterior sobre la misma zona golpea al PADRE
    //     (vivo, sin handler) sin invocar nada.
    // ------------------------------------------------------------------
    #[test]
    fn click_handler_removing_itself_runs_exactly_once() {
        let (mut tree, root, a, _b) = overlap_tree();
        tree.set_focusable(root, true);
        tree.set_focusable(a, true);
        let runs = Rc::new(RefCell::new(0u32));
        let runs_in = runs.clone();
        tree.set_on_click(
            a,
            Box::new(move |tree, id| {
                *runs_in.borrow_mut() += 1;
                tree.remove(id); // patrón legítimo: el botón se cierra
            }),
        );
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &press());
        let outcome = feed(&mut input, &mut tree, &release());
        assert!(outcome.repaint, "click con handler → repaint");
        assert_eq!(*runs.borrow(), 1, "EXACTAMENTE una invocación");
        assert!(!tree.contains(a), "el widget ya no está");

        // Release extra (sin press pendiente): no-op, sin re-invocación.
        assert_eq!(
            feed(&mut input, &mut tree, &release()),
            InputOutcome::NOTHING
        );
        assert_eq!(*runs.borrow(), 1);

        // Press+release sobre la MISMA zona: golpea a la RAÍZ (el widget
        // murió) → sin handler que invocar, sin pánico.
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), Some(root), "el press ahora enfoca la raíz");
        feed(&mut input, &mut tree, &release());
        assert_eq!(*runs.borrow(), 1);
    }

    // ==================================================================
    // Fase 5: MÁQUINA TÁCTIL (T1–T9). Los eventos sintéticos construyen
    // `WindowEvent::Touch` con `DeviceId::dummy()` (escala 1: físico ==
    // lógico). Semántica lockeada: tap = click; slop 8 lógicos decide
    // tap vs pan; pan engancha el contenedor del press y mata el click;
    // cancel limpia sin click; ids ajenos se ignoran (v1 single-touch).
    // ==================================================================

    /// `WindowEvent::Touch` sintético con el `id` (dedo) y punto FÍSICO dado.
    fn touch(phase: TouchPhase, id: u64, x: f64, y: f64) -> WindowEvent {
        WindowEvent::Touch(Touch {
            device_id: DeviceId::dummy(),
            phase,
            location: PhysicalPosition::new(x, y),
            force: None,
            id,
        })
    }

    // ------------------------------------------------------------------
    // T1. Tap = click EXACTAMENTE una vez + click-to-focus DIFERIDO al tap
    //     confirmado (Started NO enfoca) + el Started ACTUALIZA el cursor
    //     (sin CursorMoved previo, el hit-test ya funciona) + Ended cierra
    //     el gesto y limpia el hover.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_fires_click_once_focuses_and_updates_cursor() {
        let (mut tree, _root, a, _b) = overlap_tree();
        tree.set_focusable(a, true);
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();
        assert_eq!(input.cursor_position(), None, "sin cursor aún");

        // Tap = Started + Ended en el mismo punto (sin Moved intermedio).
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 7, 25.0, 50.0),
        );
        assert_eq!(
            input.cursor_position(),
            Some([25.0, 50.0]),
            "el Started fija el cursor interno que usa el hit-test"
        );
        assert_eq!(input.hover(), Some(a), "hover enter al tocar");
        assert_eq!(
            tree.focused(),
            None,
            "el Started NO enfoca: el foco se difiere al tap confirmado"
        );
        assert!(
            outcome.repaint && outcome.cursor_changed,
            "transición inicial"
        );

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 7, 25.0, 50.0),
        );
        assert_eq!(*clicks.borrow(), 1, "un tap = EXACTAMENTE un click");
        assert_eq!(
            tree.focused(),
            Some(a),
            "el tap confirmado enfoca el hit CRUDO del press"
        );
        assert_eq!(input.active_touch(), None, "el gesto se cerró");
        assert_eq!(input.hover(), None, "levantar el dedo limpia el hover");

        // El estado quedó limpio: un segundo tap vuelve a funcionar (el
        // cursor del gesto anterior persiste y el hit-test lo usa).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 8, 25.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 8, 25.0, 50.0),
        );
        assert_eq!(*clicks.borrow(), 2, "dos taps = dos clicks");
    }

    // ------------------------------------------------------------------
    // T2. Drift CORTO (< slop 8) = sigue siendo tap aunque haya Moved.
    // ------------------------------------------------------------------
    #[test]
    fn touch_drift_below_slop_is_still_a_tap() {
        let (mut tree, _root, a, _b) = overlap_tree();
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 1, 25.0, 50.0),
        );
        // Drift de √(4² + 2²) ≈ 4.47 px (< 8): dentro de A → sin cambio de
        // hover y sin scrolleable en la cadena → NOTHING en el Moved.
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 1, 29.0, 52.0),
        );
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "drift corto dentro de A no repinta"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 1, 29.0, 52.0),
        );
        assert_eq!(*clicks.borrow(), 1, "desplazamiento 4.47 ≤ slop → click");
    }

    // ------------------------------------------------------------------
    // T3. Drag LARGO sin scrolleable en la cadena: el hover sigue al dedo
    //     (leave/enter) pero el soltar NO dispara click en NINGUNO
    //     (semántica táctil estándar: movimiento = gesto, no tap).
    // ------------------------------------------------------------------
    #[test]
    fn touch_long_drag_without_scrollable_never_clicks() {
        let (mut tree, _root, a, b) = overlap_tree();
        let clicks_a = Rc::new(RefCell::new(0u32));
        let clicks_a_in = clicks_a.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_a_in.borrow_mut() += 1;
            }),
        );
        let clicks_b = Rc::new(RefCell::new(0u32));
        let clicks_b_in = clicks_b.clone();
        tree.set_on_click(
            b,
            Box::new(move |_tree, _id| {
                *clicks_b_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 3, 25.0, 50.0),
        );
        // Drag A → B (95 px > slop): sin scrolleable, el gesto no pannea,
        // pero el desplazamiento mata el tap.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 3, 120.0, 50.0),
        );
        assert_eq!(
            input.hover(),
            Some(b),
            "el hover sigue al dedo (leave A, enter B)"
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 3, 120.0, 50.0),
        );
        assert_eq!(*clicks_a.borrow(), 0, "A no recibe el click de un drag");
        assert_eq!(*clicks_b.borrow(), 0, "B tampoco (el press fue en A)");
        assert!(
            outcome.repaint,
            "el Ended limpia el hover (leave de B) → repaint"
        );
    }

    // ------------------------------------------------------------------
    // T4. Drag largo sobre SCROLLEABLE = PAN: cada Moved aplica su delta
    //     (signo de rueda: dy<0 = offset sube), acumula, NO pide re-layout
    //     y el Ended NO dispara click.
    // ------------------------------------------------------------------
    #[test]
    fn touch_drag_on_scrollable_pans_without_click() {
        let (mut tree, _root, list, items) = scroll_list();
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            items[0],
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 5, 100.0, 50.0),
        );
        // Tres drags hacia ARRIBA de −10/−15/−10: el primero ya supera el
        // slop (10 > 8) → gesto = pan. El punto sigue sobre items[0]
        // (el offset lo traslada −offset, el clip no lo corta: y<200).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 5, 100.0, 40.0),
        );
        assert_eq!(tree.scroll_offset(list), [0.0, 10.0], "dy −10 → offset +10");
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 5, 100.0, 25.0),
        );
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 25.0],
            "el pan ACUMULA deltas"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 5, 100.0, 15.0),
        );
        assert_eq!(tree.scroll_offset(list), [0.0, 35.0]);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 5, 100.0, 15.0),
        );
        assert_eq!(*clicks.borrow(), 0, "un pan NUNCA termina en click");
        assert!(!tree.needs_layout(vp()), "el pan NO invalida el layout");
        assert!(tree.needs_scene(), "pero SÍ invalida la escena");
    }

    // ------------------------------------------------------------------
    // T5. Cancel: limpia gesto/pressed/hover SIN click; el foco NO se
    //     toca; un Ended tardío del gesto cancelado es no-op.
    // ------------------------------------------------------------------
    #[test]
    fn touch_cancel_clears_gesture_without_click() {
        let (mut tree, _root, a, _b) = overlap_tree();
        tree.set_focusable(a, true);
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();
        // Foco previo EXPLÍCITO: el Started ya no enfoca por sí solo, así que
        // el cancel debe conservar exactamente este foco.
        tree.set_focus(Some(a));
        assert_eq!(tree.focused(), Some(a));

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 1, 25.0, 50.0),
        );
        assert_eq!(
            tree.focused(),
            Some(a),
            "el Started no toca el foco (ni siquiera para reafirmarlo)"
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 1, 25.0, 50.0),
        );
        assert_eq!(*clicks.borrow(), 0, "cancel NUNCA hace click");
        assert_eq!(input.active_touch(), None, "el gesto se cerró");
        assert_eq!(input.hover(), None, "el hover se limpió (leave)");
        assert_eq!(tree.focused(), Some(a), "el foco NO se toca en cancel");
        assert!(
            outcome.repaint,
            "había hover resaltado que limpiar → repaint"
        );

        // El Ended tardío del gesto cancelado (id ya liberado) es no-op.
        assert_eq!(
            feed(
                &mut input,
                &mut tree,
                &touch(TouchPhase::Ended, 1, 25.0, 50.0)
            ),
            InputOutcome::NOTHING
        );
        assert_eq!(*clicks.borrow(), 0);
    }

    // ------------------------------------------------------------------
    // T6. v1 SINGLE-TOUCH: el segundo dedo (id ajeno) se ignora por
    //     completo — no roba el gesto, no mueve el cursor, su Ended no
    //     dispara nada; el Ended del dedo del gesto SÍ.
    // ------------------------------------------------------------------
    #[test]
    fn touch_foreign_finger_ids_are_ignored() {
        let (mut tree, _root, a, _b) = overlap_tree();
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 1, 25.0, 50.0),
        );
        // Segundo dedo sobre B mientras el gesto 1 está activo → ignorado.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 2, 120.0, 50.0),
        );
        assert_eq!(
            input.active_touch(),
            Some(1),
            "el gesto sigue siendo el dedo 1"
        );
        assert_eq!(input.hover(), Some(a), "el segundo dedo no robó el hover");

        // Moved del dedo 2 → ni pan ni cursor nuevo.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 2, 300.0, 50.0),
        );
        assert_eq!(
            input.cursor_position(),
            Some([25.0, 50.0]),
            "el dedo 2 no mueve el cursor"
        );
        // Ended del dedo 2 → ignorado (no cierra el gesto ni clickea).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 2, 120.0, 50.0),
        );
        assert_eq!(input.active_touch(), Some(1));
        assert_eq!(*clicks.borrow(), 0, "el Ended ajeno no dispara el click");

        // Ended del dedo del gesto → tap → click.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 1, 25.0, 50.0),
        );
        assert_eq!(*clicks.borrow(), 1);
        assert_eq!(input.active_touch(), None);
    }

    // ------------------------------------------------------------------
    // T7. SIGNO del pan (idéntico a la rueda: drag abajo = offset baja,
    //     clampeado a 0 en el tope) y acumulación de deltas en la dirección
    //     contraria.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_sign_matches_wheel_and_accumulates() {
        let (mut tree, _root, list, _items) = scroll_list();
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 9, 100.0, 50.0),
        );
        // Arrastrar hacia ABAJO 40 px en el tope (offset 0): delta > 0 baja
        // el offset → clamp absorbe → offset 0 (como el wheel y>0).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 9, 100.0, 90.0),
        );
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 0.0],
            "drag abajo en el tope → clamp a 0"
        );

        // Dos drags hacia ARRIBA: −30 y −20 → offset 30 y 50 (sube igual
        // que con la rueda hacia abajo).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 9, 100.0, 60.0),
        );
        assert_eq!(tree.scroll_offset(list), [0.0, 30.0]);
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 9, 100.0, 40.0),
        );
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 50.0],
            "el pan acumula los deltas"
        );
        assert!(!tree.needs_layout(vp()), "el pan jamás pide re-layout");
    }

    // ------------------------------------------------------------------
    // T8. RESET entre gestos: el Started nuevo limpia el pan residual del
    //     gesto anterior (un drag largo no envenena al tap siguiente).
    // ------------------------------------------------------------------
    #[test]
    fn touch_state_resets_between_gestures() {
        let (mut tree, _root, a, _b) = overlap_tree();
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        // Gesto 1: drag largo (> slop, sin scrolleable) → soltar sin click.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 1, 25.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 1, 130.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 1, 130.0, 50.0),
        );
        assert_eq!(*clicks.borrow(), 0);

        // Gesto 2: tap limpio de VUELTA a A → el estado nuevo NO arrastra
        // el pan/cursor del gesto anterior: el slop mide desde el Started
        // nuevo (distancia 0) y el click vuelve a dispararse.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 2, 25.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 2, 25.0, 50.0),
        );
        assert_eq!(
            *clicks.borrow(),
            1,
            "el gesto nuevo arranca sin pan residual"
        );

        // Gesto 3: otro tap sobre A → exactamente un click más (sin
        // duplicados por estado residual).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 3, 25.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 3, 25.0, 50.0),
        );
        assert_eq!(*clicks.borrow(), 2);
    }

    // ------------------------------------------------------------------
    // T9. MICRO-drag sobre scrolleable (≤ slop): el delta igualmente se
    //     aplicó (3 px de scroll) pero el gesto sigue siendo TAP → click.
    // ------------------------------------------------------------------
    #[test]
    fn touch_micro_drag_on_scrollable_is_still_a_tap() {
        let (mut tree, _root, list, items) = scroll_list();
        let clicks = Rc::new(RefCell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            items[0],
            Box::new(move |_tree, _id| {
                *clicks_in.borrow_mut() += 1;
            }),
        );
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 4, 100.0, 50.0),
        );
        // Drift de 3 px (< slop 8): el delta SÍ aplica al offset del
        // contenedor, pero el gesto NO se marca como pan.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 4, 100.0, 47.0),
        );
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 3.0],
            "el micro-pan aplicó su delta (imperceptible, sin slop)"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 4, 100.0, 47.0),
        );
        assert_eq!(
            *clicks.borrow(),
            1,
            "drift ≤ slop sobre scrolleable sigue siendo tap"
        );
    }

    // ------------------------------------------------------------------
    // T10. TAP de fondo (sin pan): el objetivo CRUDO no tiene ancestro
    //     enfocable/clicable/arrastrable → `set_focus(None)` dispara los
    //     hooks `blur` existentes (IME off). Cubre un label inerte no
    //     enfocable y la raíz que llena la viewport (ambos no enfocables).
    //
    //     Réplica de la PRECONDICIÓN del fixture real de la app Samsung:
    //     la raíz se marca `set_focusable(root, false)` y los labels inertes
    //     también. El default histórico de `focusable` sigue siendo `true`:
    //     NO se toca el contrato del árbol; sin esa marca la raíz/label sería
    //     enfocable y no habría blur (alcance explícito, no global).
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_inert_background_clears_focus_and_ime_via_blur() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let editor = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        // Label/panel INERTE: no enfocable y sin click/drag.
        let label = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(label, false);
        tree.set_focusable(editor, true);
        assert!(tree.compute_layout(root, vp()));

        // Hooks reales de foco/blur como los instala un editor: el blur
        // apaga el IME (la señal que el motor traduce a set_ime_allowed).
        let blurs = Rc::new(Cell::new(0u32));
        let blur_in = blurs.clone();
        tree.set_on_blur(
            editor,
            Box::new(move |tree: &mut WidgetTree, id: WidgetId| {
                blur_in.set(blur_in.get() + 1);
                tree.set_ime_active(id, false);
            }),
        );
        tree.set_on_focus(
            editor,
            Box::new(|tree: &mut WidgetTree, id: WidgetId| {
                tree.set_ime_active(id, true);
            }),
        );
        tree.set_focus(Some(editor));
        assert_eq!(tree.focused(), Some(editor));
        assert_eq!(tree.ime_active(), Some(editor), "el foco pide el IME");

        let mut input = InputState::new();
        // Tap sobre el label inerte → fondo.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 21, 200.0, 50.0),
        );
        assert_eq!(
            hit_test(&tree, VIEWPORT, [200.0, 50.0]),
            Some(label),
            "el tap cae en el label inerte"
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 21, 200.0, 50.0),
        );
        assert_eq!(tree.focused(), None, "tap de fondo limpia el foco");
        assert_eq!(tree.ime_active(), None, "el blur existente apaga el IME");
        assert_eq!(blurs.get(), 1, "el blur corre UNA vez");
        assert!(outcome.repaint, "soltar el foco pide un frame nuevo");

        // Tap sobre la RAÍZ (llena la viewport, no enfocable) → idem.
        tree.set_focus(Some(editor));
        assert_eq!(tree.ime_active(), Some(editor), "el foco reabre el IME");
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 22, 50.0, 250.0),
        );
        assert_eq!(
            hit_test(&tree, VIEWPORT, [50.0, 250.0]),
            Some(root),
            "zona de fondo de la raíz"
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 22, 50.0, 250.0),
        );
        assert_eq!(tree.focused(), None, "tap sobre la raíz limpia el foco");
        assert_eq!(tree.ime_active(), None, "y el blur apaga el IME");
        assert_eq!(blurs.get(), 2, "un blur por cada tap de fondo");
        assert!(outcome.repaint);
    }

    // ------------------------------------------------------------------
    // T11. TAP sobre control CLICABLE NO ENFOCABLE: no es fondo (tiene
    //     ancestro con click) → conserva el foco actual y dispara el click.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_clickable_unfocusable_keeps_focus_and_fires_click() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let editor = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let button = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(button, false);
        tree.set_focusable(editor, true);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        tree.set_focus(Some(editor));
        assert!(tree.compute_layout(root, vp()));

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 23, 200.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 23, 200.0, 50.0),
        );
        assert_eq!(clicks.get(), 1, "el click del control corre");
        assert_eq!(
            tree.focused(),
            Some(editor),
            "un control clicable no enfocable NO roba el foco"
        );
    }

    // ------------------------------------------------------------------
    // T12. TAP dentro del editor enfocado: conserva foco (no es fondo) y
    //      dispara su click normal.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_inside_focused_editor_keeps_focus_and_clicks() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let editor = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(editor, true);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            editor,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        tree.set_focus(Some(editor));
        assert!(tree.compute_layout(root, vp()));

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 24, 50.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 24, 50.0, 50.0),
        );
        assert_eq!(clicks.get(), 1, "el click del editor corre");
        assert_eq!(
            tree.focused(),
            Some(editor),
            "tocar el editor enfocado conserva el foco"
        );
    }

    // ------------------------------------------------------------------
    // T13. PAN sobre fondo: NUNCA limpia el foco (el blur es solo del tap
    //      terminado sin pan).
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_on_background_does_not_blur_focus() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let editor = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(editor, true);
        assert!(tree.compute_layout(root, vp()));
        tree.set_focus(Some(editor));

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 25, 300.0, 200.0),
        );
        // Desplazamiento > slop: pan (sin scrolleable en la cadena).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 25, 300.0, 100.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 25, 300.0, 100.0),
        );
        assert_eq!(
            tree.focused(),
            Some(editor),
            "un pan sobre fondo NO limpia el foco"
        );
    }

    // ------------------------------------------------------------------
    // T14. PAN por eje: un contenedor scrolleable SIN overflow en Y no se
    //      come el gesto; el ancestro con overflow Y (la raíz) recibe el
    //      delta Y. El eje X sin overflow se descarta.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_skips_scrollable_without_axis_overflow_and_scrolls_root_y() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(root, false);
        // Panel REALMENTE scrolleable: overflow X > 0 (items de 500 en un
        // viewport de 400) y overflow Y = 0 (su altura auto abraza el
        // contenido de 600). Así el routing viejo "primer scrolleable 2D"
        // elegía el PANEL y clampeaba el delta Y a 0, dejando la raíz sin
        // scrollear; el routing por eje debe saltarlo en Y y llegar a la
        // raíz.
        let panel = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: auto(),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..6 {
            tree.create_widget(
                Some(panel),
                Style {
                    size: taffy::Size {
                        width: length(500.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
        tree.set_scrollable(panel, true);
        tree.set_scrollable(root, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(
            tree.scroll_max(panel),
            [100.0, 0.0],
            "el panel scrollea SOLO en X (real, no un no-scrollable de paso)"
        );
        assert_eq!(
            tree.scroll_max(root),
            [0.0, 300.0],
            "la raíz tiene overflow Y (contenido 600 − viewport 300)"
        );

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 26, 200.0, 50.0),
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 26, 200.0, 30.0),
        );
        assert_eq!(
            tree.scroll_offset(panel),
            [0.0, 0.0],
            "el panel sin overflow Y no consume el delta vertical"
        );
        assert_eq!(
            tree.scroll_offset(root),
            [0.0, 20.0],
            "el delta Y salta el panel sin overflow Y y scrollea la raíz"
        );
        assert!(outcome.repaint);
        assert!(!tree.needs_layout(vp()), "el pan NO invalida el layout");
    }

    /// Fixture de anidado por eje: INNER horizontal (overflow X: 3 items de
    /// 100 → max [100, 0]) dentro de un OUTER vertical (inner 100 + tail 200
    /// → max [0, 100]). El item[0] ocupa (0..100, 0..100). Devuelve
    /// `(tree, outer, inner, items)`.
    fn nested_horizontal_inner_vertical_outer() -> (WidgetTree, WidgetId, WidgetId, Vec<WidgetId>) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let outer = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        // INNER: fila 200×100 scrolleable, SOLO overflow X (3 items de 100).
        let inner = tree.create_widget(
            Some(outer),
            Style {
                flex_direction: taffy::FlexDirection::Row,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let items: Vec<WidgetId> = (0..3)
            .map(|_| {
                tree.create_widget(
                    Some(inner),
                    Style {
                        size: taffy::Size {
                            width: length(100.0),
                            height: length(100.0),
                        },
                        flex_shrink: 0.0,
                        ..Style::default()
                    },
                    Paint::None,
                )
            })
            .collect();
        // Tail: da al outer contenido 300 (inner 100 + tail 200) → overflow Y.
        tree.create_widget(
            Some(outer),
            Style {
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(outer, true);
        tree.set_scrollable(inner, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(outer), [0.0, 100.0]);
        assert_eq!(tree.scroll_max(inner), [100.0, 0.0]);
        (tree, outer, inner, items)
    }

    // ------------------------------------------------------------------
    // T15. PAN en DIAGONAL con anidado por eje: inner horizontal (overflow
    //      X), outer vertical (overflow Y) → X al inner, Y al outer en el
    //      MISMO evento, como la rueda.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_diagonal_routes_x_to_horizontal_inner_and_y_to_vertical_outer() {
        let (mut tree, outer, inner, _items) = nested_horizontal_inner_vertical_outer();

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 27, 50.0, 50.0),
        );
        // Diagonal (−20, −20) en UN evento: cada eje a SU contenedor.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 27, 30.0, 30.0),
        );
        assert_eq!(
            tree.scroll_offset(inner),
            [20.0, 0.0],
            "el eje X va al inner horizontal"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 20.0],
            "el eje Y salta el inner sin overflow Y y va al outer vertical"
        );
    }

    // ------------------------------------------------------------------
    // T16. CALLBACK del eje X en pan diagonal: `on_scroll` puede eliminar el
    //      objetivo CRUDO del press y/o el propio contenedor X. El eje Y NO
    //      asume ids válidos cacheados (revalidación) y los eventos
    //      siguientes (Moved/Ended) deben seguir siendo seguros.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_diagonal_on_scroll_removing_pressed_is_safe() {
        let (mut tree, outer, inner, items) = nested_horizontal_inner_vertical_outer();
        let pressed = items[0];
        tree.set_on_scroll(
            inner,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                // Callback del eje X: mata el objetivo CRUDO del pan y el
                // contenedor cuyo scroll corre. El árbol permite mutar aquí;
                // el input debe revalidar antes de resolver el eje Y.
                if tree.contains(pressed) {
                    tree.remove(pressed);
                }
                if tree.contains(inner) {
                    tree.remove(inner);
                }
            }),
        );

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 28, 50.0, 50.0),
        );
        assert_eq!(input.pressed, Some(pressed), "press crudo en el item");
        // Diagonal (−20, −20): el eje X scrollea el inner y dispara el
        // callback que elimina pressed/inner. El eje Y ya no puede paniquear
        // con un `pressed` muerto.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 28, 30.0, 30.0),
        );
        assert!(!tree.contains(pressed), "el callback eliminó el pressed");
        assert!(!tree.contains(inner), "el callback eliminó el contenedor X");
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "sin pressed vivo el eje Y no aplica nada (sin pánico)"
        );

        // Estado de input posterior: Moved y Ended no tocan ids muertos.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 28, 20.0, 20.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 28, 20.0, 20.0),
        );
        assert_eq!(input.active_touch(), None, "el gesto se cierra sin pánico");
        assert_eq!(input.pressed, None, "pressed se limpia al soltar");
        assert_eq!(input.click_target, None, "click_target se limpia al soltar");
        assert_eq!(input.hover(), None, "el Ended limpia el hover");
    }

    // ==================================================================
    // T17–T20: EDITORES REALES (TextField/TextArea) + MÁQUINA TÁCTIL.
    // El foco táctil se difiere al tap confirmado: un pan sobre un editor
    // no lo enfoca, no abre el IME y no mueve el caret. Los TextField son
    // componentes reales del engine; sus decoraciones nacen enfocables por
    // defecto, así que el fixture las marca NO enfocables (como el wrapper
    // de UI de la app) para que el contenedor sea el único candidato.
    // ==================================================================

    /// Dos `TextField` reales: `inside` dentro de un scroller vertical externo
    /// con overflow REAL y `outside` fuera de él (foco previo que el pan no
    /// debe robar). El `inside` ocupa la franja (0..220, 0..36).
    fn text_fields_inside_outer_scroller() -> (WidgetTree, WidgetId, WidgetId, TextField, TextField)
    {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(root, false);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(120.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        let inside = TextField::new(
            &mut tree,
            scroller,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        // Relleno: contenido 36 + 300 = 336 > viewport 120 → overflow Y real.
        tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(220.0),
                    height: length(300.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let outside = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        for field in [&inside, &outside] {
            let decorations = tree.children(field.widget()).to_vec();
            for id in decorations {
                tree.set_focusable(id, false);
            }
        }
        assert!(tree.compute_layout(root, vp()));
        assert!(
            tree.scroll_max(scroller)[1] > 0.0,
            "fixture: el scroller externo tiene overflow Y"
        );
        (tree, root, scroller, inside, outside)
    }

    /// `TextArea` real con overflow INTERNO dentro de un scroller externo que
    /// TAMBIÉN tiene overflow Y: el pan debe quedarse en el contenedor más
    /// cercano (el área) sin mover el externo.
    fn text_area_with_inner_and_outer_overflow() -> (WidgetTree, WidgetId, WidgetId, TextArea) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(root, false);
        let outer = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(outer, true);
        let area = TextArea::new(
            &mut tree,
            outer,
            TextAreaOpts {
                width: 320.0,
                height: 160.0,
                ..TextAreaOpts::default()
            },
        );
        // Relleno: contenido 160 + 300 = 460 > viewport 200 → overflow Y.
        tree.create_widget(
            Some(outer),
            Style {
                size: taffy::Size {
                    width: length(320.0),
                    height: length(300.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, vp()));
        let _ = tree.run_post_layout_hooks();
        assert!(
            tree.scroll_max(area.widget())[1] > 0.0,
            "fixture: el área tiene overflow Y propio"
        );
        assert!(
            tree.scroll_max(outer)[1] > 0.0,
            "fixture: el scroller externo también tiene overflow Y"
        );
        (tree, root, outer, area)
    }

    // ------------------------------------------------------------------
    // T17. Tap sobre un `TextField` real: el Started NO enfoca ni pide IME
    //      ni incrementa el serial; el Ended (tap confirmado) enfoca ANTES
    //      del click, cuyo handler re-pide el IME (`request_ime` exige
    //      foco). Un re-tap sobre el campo ya enfocado vuelve a solicitar
    //      el teclado (serial +1) sin cambiar foco.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_text_field_defers_focus_and_reopens_ime() {
        let (mut tree, _root, _scroller, inside, _outside) = text_fields_inside_outer_scroller();
        assert_eq!(tree.focused(), None, "fixture: sin foco previo");
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.ime_request_serial(), 0);

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 31, 150.0, 18.0),
        );
        assert_eq!(tree.focused(), None, "el Started sobre el editor NO enfoca");
        assert_eq!(
            tree.ime_active(),
            None,
            "el Started NO abre el teclado virtual"
        );
        assert_eq!(
            tree.ime_request_serial(),
            0,
            "el Started no registra una petición de IME"
        );

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 31, 150.0, 18.0),
        );
        assert_eq!(
            tree.focused(),
            Some(inside.widget()),
            "el tap confirmado enfoca el contenedor del campo"
        );
        assert_eq!(
            tree.ime_active(),
            Some(inside.widget()),
            "el foco abre la intención de IME"
        );
        assert_eq!(
            tree.ime_request_serial(),
            1,
            "el click del campo corre con foco ya puesto: request_ime efectivo"
        );

        // Re-tap sobre el MISMO campo ya enfocado: set_focus es no-op, pero
        // el click re-solicita el IME (caso teclado oculto con "atrás").
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 32, 150.0, 18.0),
        );
        assert_eq!(tree.focused(), Some(inside.widget()));
        assert_eq!(tree.ime_request_serial(), 1);
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 32, 150.0, 18.0),
        );
        assert_eq!(
            tree.focused(),
            Some(inside.widget()),
            "el re-tap conserva el foco"
        );
        assert_eq!(
            tree.ime_request_serial(),
            2,
            "el re-tap vuelve a pedir el IME (serial +1)"
        );
    }

    // ------------------------------------------------------------------
    // T18. Pan sobre un `TextField` dentro de un scroller externo: mueve el
    //      scroller EXTERNO, no enfoca el campo, conserva el foco/IME previo
    //      y no mueve el caret (no hay click).
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_on_text_field_scrolls_outer_and_keeps_focus_and_caret() {
        let (mut tree, root, scroller, inside, outside) = text_fields_inside_outer_scroller();
        // Texto real + caret al final: el pan NO debe tocarlo.
        inside.state().borrow_mut().insert_str("hola mundo");
        inside.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(
            inside.state().borrow().cursor(),
            10,
            "fixture: caret al final"
        );
        tree.set_focus(Some(outside.widget()));
        assert_eq!(tree.ime_active(), Some(outside.widget()));
        let serial = tree.ime_request_serial();

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 33, 50.0, 18.0),
        );
        assert_eq!(
            tree.focused(),
            Some(outside.widget()),
            "el Started sobre el campo NO roba el foco previo"
        );
        assert_eq!(tree.ime_active(), Some(outside.widget()));
        assert_eq!(tree.ime_request_serial(), serial);

        // Drag hacia ARRIBA 18 px (> slop 8): dy −18 → offset +18.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 33, 50.0, 0.0),
        );
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 18.0],
            "el pan engancha el scroller EXTERNO (el TextField no es scrolleable)"
        );
        assert_eq!(tree.focused(), Some(outside.widget()));
        assert_eq!(tree.ime_active(), Some(outside.widget()));
        assert_eq!(tree.ime_request_serial(), serial);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 33, 50.0, 0.0),
        );
        assert_eq!(
            inside.state().borrow().cursor(),
            10,
            "el pan no mueve el caret (no hubo click)"
        );
        assert_eq!(
            tree.focused(),
            Some(outside.widget()),
            "soltar tras pan conserva el foco previo"
        );
        assert_eq!(tree.ime_active(), Some(outside.widget()));
        assert_eq!(tree.ime_request_serial(), serial);
    }

    // ------------------------------------------------------------------
    // T19. Pan sobre un `TextArea` con overflow propio dentro de un scroller
    //      externo también con overflow: mueve SOLO el interno, sin foco ni
    //      IME y sin mover el caret.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_on_text_area_scrolls_inner_not_outer_without_focus_or_ime() {
        let (mut tree, _root, outer, area) = text_area_with_inner_and_outer_overflow();
        // Offset interno a cero para medir el delta exacto del pan (el hook
        // post-layout autoscrollea al caret al final).
        let applied = tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        assert_eq!(applied, [0.0, 0.0], "fixture: área al tope");
        let cursor_before = area.state().borrow().cursor();

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 34, 50.0, 50.0),
        );
        assert_eq!(tree.focused(), None, "el Started no enfoca el TextArea");
        assert_eq!(tree.ime_active(), None, "ni pide el IME");

        // Drag hacia ARRIBA 20 px (> slop): offset interno +20.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 34, 50.0, 30.0),
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 20.0],
            "el pan scrollea el contenedor INTERNO del área"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "el scroller externo no se mueve (routing axis-aware, sin chaining)"
        );
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 34, 50.0, 30.0),
        );
        assert_eq!(
            area.state().borrow().cursor(),
            cursor_before,
            "sin click el caret no se mueve"
        );
        assert_eq!(tree.focused(), None, "un pan nunca enfoca");
        assert_eq!(tree.ime_active(), None, "un pan nunca abre el teclado");
        assert_eq!(tree.ime_request_serial(), 0);
    }

    /// Caret esperado de un tap sobre el `TextArea` del fixture (320×160,
    /// padding 10/8, fuente 14, `wrap anywhere`, ancho de texto 300): replica
    /// el shaping de `TextArea::handle_click` usando el offset PREVIO al
    /// gesto, que es el que el usuario veía bajo el dedo.
    fn area_expected_caret_for_tap(
        tree: &mut WidgetTree,
        area: &TextArea,
        x: f32,
        y: f32,
        scroll_y: f32,
    ) -> usize {
        let style = TextStyle {
            font_size: 14.0,
            family: None,
            weight: None,
        };
        let layout =
            tree.text_system_mut()
                .layout_text_with_wrap(&area.text(), &style, Some(300.0), true);
        let (index, _) = layout.index_at_point_with_affinity(x - 10.0, y - 8.0 + scroll_y);
        index
    }

    // ------------------------------------------------------------------
    // T19b. REGRESIÓN foco-antes-click: un `TextArea` SIN foco, caret al
    //       final y offset [0, 0] recibe un tap en (50, 50). El foco (que
    //       precede al click para que `request_ime` funcione) NO debe
    //       autoscrollear al caret VIEJO y hacer que el click traduzca la
    //       coordenada contra el nuevo offset: el caret debe quedar en la
    //       línea visible tocada y el viewport no debe saltar al final.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_unfocused_text_area_places_caret_at_visible_line_without_jump() {
        let (mut tree, _root, _outer, area) = text_area_with_inner_and_outer_overflow();
        assert_eq!(
            tree.set_scroll_offset(area.widget(), [0.0, 0.0]),
            [0.0, 0.0],
            "fixture: área en el tope"
        );
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
        let cursor_before = area.state().borrow().cursor();
        assert_eq!(
            cursor_before,
            area.text().chars().count(),
            "fixture: caret al final (fuera del viewport)"
        );
        let expected = area_expected_caret_for_tap(&mut tree, &area, 50.0, 50.0, 0.0);
        assert_ne!(expected, cursor_before, "fixture: el tap no cae al final");

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 36, 50.0, 50.0),
        );
        assert_eq!(tree.focused(), None, "Started no enfoca");
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 0.0],
            "Started tampoco mueve el scroll"
        );

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 36, 50.0, 50.0),
        );
        assert_eq!(
            tree.focused(),
            Some(area.widget()),
            "el tap confirmado enfoca el área (necesario para request_ime)"
        );
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(
            area.state().borrow().cursor(),
            expected,
            "el caret queda en la línea visual tocada, no donde autoscrolleó el foco"
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 0.0],
            "el viewport no salta al caret viejo: el caret tocado ya era visible"
        );
    }

    // ------------------------------------------------------------------
    // T19c. Tap tras PAN sin foco: un pan real deja el offset en 40 y el tap
    //       en (50, 50) debe mapear al texto que el usuario veía (offset 40),
    //       no al que resulta de autoscrollear al caret viejo durante el foco
    //       previo al click. El offset se conserva.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_text_area_after_pan_maps_to_visible_text_without_focus_jump() {
        let (mut tree, _root, _outer, area) = text_area_with_inner_and_outer_overflow();
        assert_eq!(
            tree.set_scroll_offset(area.widget(), [0.0, 0.0]),
            [0.0, 0.0],
            "fixture: área en el tope"
        );
        assert_eq!(tree.focused(), None);
        let mut input = InputState::new();

        // Pan real SIN foco: offset 0 → 40 (dy −40 > slop).
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 37, 50.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 37, 50.0, 10.0),
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 40.0],
            "el pan mueve el scroll interno sin enfocar"
        );
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 37, 50.0, 10.0),
        );
        assert_eq!(tree.focused(), None, "soltar el pan no enfoca");

        let cursor_before = area.state().borrow().cursor();
        let expected = area_expected_caret_for_tap(&mut tree, &area, 50.0, 50.0, 40.0);
        assert_ne!(expected, cursor_before, "fixture: el tap no cae al final");

        // Tap sobre el contenido visible con el offset del pan.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 38, 50.0, 50.0),
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 40.0],
            "el Started del tap conserva el offset del pan"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 38, 50.0, 50.0),
        );
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(
            area.state().borrow().cursor(),
            expected,
            "el click mapea contra el offset visible durante el gesto"
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 40.0],
            "el foco no arrastra el viewport al caret viejo"
        );
    }

    // ------------------------------------------------------------------
    // T19d. Alcance del anclaje: un widget enfocable NO scrolleable dentro
    //       de un scroller cuyo `on_focus` mueve INTENCIONALMENTE el padre
    //       conserva ese desplazamiento. Solo se ancla el PROPIO control
    //       tocado si es scrolleable y destino del click.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_focusable_widget_preserves_intentional_parent_focus_scroll() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(120.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        let card = tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        // Relleno: contenido 100 + 300 > viewport 120 → overflow Y real.
        tree.set_focusable(card, true);
        tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(300.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        assert!(
            tree.scroll_max(scroller)[1] > 60.0,
            "fixture: el scroller padre tiene recorrido"
        );
        assert!(
            !tree.scrollable(card),
            "fixture: la tarjeta no es scrolleable"
        );
        tree.set_on_focus(
            card,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                // Intencional: enfocar la tarjeta desplaza el scroller PADRE.
                // El anclaje acotado al control tocado NO debe revertirlo.
                let _ = tree.set_scroll_offset(scroller, [0.0, 60.0]);
            }),
        );

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 39, 50.0, 50.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 39, 50.0, 50.0),
        );
        assert_eq!(tree.focused(), Some(card));
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 60.0],
            "el scroll intencional del on_focus del padre se preserva"
        );
    }

    // ------------------------------------------------------------------
    // T19e. Re-tap sobre un `TextArea` YA enfocado: sin cambio de foco no
    //       hay ancla ni autoscroll extra; el click coloca el caret tocado
    //       (visible) y conserva el offset.
    // ------------------------------------------------------------------
    #[test]
    fn touch_retap_on_focused_text_area_places_caret_without_extra_focus_scroll() {
        let (mut tree, _root, _outer, area) = text_area_with_inner_and_outer_overflow();
        // Enfocar autoscrollea al caret final; volver al tope deja un offset
        // visible desde el que el re-tap debe mapear sin salto adicional.
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(
            tree.set_scroll_offset(area.widget(), [0.0, 0.0]),
            [0.0, 0.0]
        );
        let serial = tree.ime_request_serial();
        let cursor_before = area.state().borrow().cursor();
        let expected = area_expected_caret_for_tap(&mut tree, &area, 50.0, 50.0, 0.0);
        assert_ne!(expected, cursor_before, "fixture: el tap no cae al final");

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 45, 50.0, 50.0),
        );
        assert_eq!(
            tree.focused(),
            Some(area.widget()),
            "el re-tap conserva el foco"
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 0.0],
            "Started no mueve el scroll"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 45, 50.0, 50.0),
        );
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(
            area.state().borrow().cursor(),
            expected,
            "el click coloca el caret en la línea tocada"
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 0.0],
            "sin autoscroll extra en el re-tap (caret visible)"
        );
        assert_eq!(
            tree.ime_request_serial(),
            serial + 1,
            "el re-tap pide el IME una vez"
        );
    }

    // ------------------------------------------------------------------
    // T21. Pan sobre el MISMO `TextField` ya enfocado: mueve su scroller
    //       externo y conserva foco, IME (serial sin cambios) y caret.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_on_focused_text_field_keeps_focus_ime_serial_and_caret() {
        let (mut tree, root, scroller, inside, _outside) = text_fields_inside_outer_scroller();
        inside.state().borrow_mut().insert_str("hola mundo");
        inside.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, vp()));
        tree.set_focus(Some(inside.widget()));
        assert_eq!(tree.ime_active(), Some(inside.widget()));
        let serial = tree.ime_request_serial();
        assert_eq!(inside.state().borrow().cursor(), 10);

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 40, 50.0, 18.0),
        );
        assert_eq!(tree.focused(), Some(inside.widget()));
        assert_eq!(tree.ime_active(), Some(inside.widget()));
        assert_eq!(tree.ime_request_serial(), serial);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 40, 50.0, 0.0),
        );
        assert_eq!(tree.scroll_offset(scroller), [0.0, 18.0]);
        assert_eq!(
            inside.state().borrow().cursor(),
            10,
            "el pan no mueve el caret del campo enfocado"
        );
        assert_eq!(tree.focused(), Some(inside.widget()));
        assert_eq!(tree.ime_active(), Some(inside.widget()));
        assert_eq!(tree.ime_request_serial(), serial);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 40, 50.0, 0.0),
        );
        assert_eq!(inside.state().borrow().cursor(), 10);
        assert_eq!(tree.focused(), Some(inside.widget()));
        assert_eq!(tree.ime_active(), Some(inside.widget()));
        assert_eq!(
            tree.ime_request_serial(),
            serial,
            "un pan no re-solicita el IME"
        );
    }

    // ------------------------------------------------------------------
    // T22. Pan sobre el MISMO `TextArea` ya enfocado: mueve su scroll
    //       INTERNO y conserva foco, IME (serial) y caret.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_on_focused_text_area_keeps_focus_ime_serial_and_caret() {
        let (mut tree, _root, _outer, area) = text_area_with_inner_and_outer_overflow();
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        let serial = tree.ime_request_serial();
        let cursor = area.state().borrow().cursor();
        assert_eq!(
            tree.set_scroll_offset(area.widget(), [0.0, 40.0]),
            [0.0, 40.0],
            "fixture: offset intermedio con el área enfocada"
        );

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 41, 50.0, 50.0),
        );
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(tree.ime_request_serial(), serial);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 41, 50.0, 30.0),
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 60.0],
            "el pan mueve el scroll interno del área enfocada"
        );
        assert_eq!(
            area.state().borrow().cursor(),
            cursor,
            "el pan no mueve el caret del área enfocada"
        );
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(tree.ime_request_serial(), serial);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 41, 50.0, 30.0),
        );
        assert_eq!(area.state().borrow().cursor(), cursor);
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(tree.ime_request_serial(), serial);
    }

    // ------------------------------------------------------------------
    // T23. Tap transfiere foco A→B: el serial de IME avanza EXACTAMENTE una
    //       vez (click de B con foco ya puesto) y B queda como dueño.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_transfer_focus_requests_ime_once() {
        let (mut tree, _root, _scroller, inside, outside) = text_fields_inside_outer_scroller();
        tree.set_focus(Some(inside.widget()));
        assert_eq!(tree.ime_active(), Some(inside.widget()));
        let serial = tree.ime_request_serial();

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 42, 150.0, 138.0),
        );
        assert_eq!(
            tree.focused(),
            Some(inside.widget()),
            "el Started no transfiere el foco"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 42, 150.0, 138.0),
        );
        assert_eq!(tree.focused(), Some(outside.widget()));
        assert_eq!(tree.ime_active(), Some(outside.widget()));
        assert_eq!(
            tree.ime_request_serial(),
            serial + 1,
            "una transferencia por tap = una sola petición de IME"
        );
    }

    // ------------------------------------------------------------------
    // T24. Drag largo sobre un `TextField` SIN foco: no enfoca, no abre IME
    //       y no mueve el caret; solo pan del scroller externo.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_on_unfocused_text_field_does_not_focus() {
        let (mut tree, _root, scroller, inside, _outside) = text_fields_inside_outer_scroller();
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.ime_request_serial(), 0);
        let cursor = inside.state().borrow().cursor();

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 43, 150.0, 18.0),
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 43, 150.0, 0.0),
        );
        assert_eq!(tree.scroll_offset(scroller), [0.0, 18.0]);
        assert_eq!(tree.focused(), None, "el pan no enfoca el TextField");
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.ime_request_serial(), 0);
        assert_eq!(inside.state().borrow().cursor(), cursor);

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 43, 150.0, 0.0),
        );
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.ime_request_serial(), 0);
        assert_eq!(inside.state().borrow().cursor(), cursor);
    }

    // ------------------------------------------------------------------
    // T25. El `on_scroll` disparado por el anclaje/restauración del foco
    //       puede eliminar el `TextArea` antes del click: los guards de ids
    //       vivos evitan tocar handles muertos y no se pide IME.
    // ------------------------------------------------------------------
    #[test]
    fn text_area_focus_scroll_anchor_survives_on_scroll_removing_area() {
        let (mut tree, _root, _outer, area) = text_area_with_inner_and_outer_overflow();
        let container = area.widget();
        assert_eq!(tree.set_scroll_offset(container, [0.0, 0.0]), [0.0, 0.0]);
        let calls = Rc::new(Cell::new(0u32));
        let calls_in = calls.clone();
        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, offset: [f32; 2]| {
                calls_in.set(calls_in.get() + 1);
                // 1ª llamada: autoscroll del foco al caret viejo (fin).
                // 2ª llamada: restauración del ancla al offset previo (0):
                // el callback mata el área y los guards deben sobrevivir.
                if offset[1] < 10.0 && tree.contains(container) {
                    tree.remove(container);
                }
            }),
        );

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 44, 50.0, 50.0),
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 44, 50.0, 50.0),
        );
        assert_eq!(
            calls.get(),
            2,
            "autoscroll del foco + restauración del ancla"
        );
        assert!(!tree.contains(container), "el callback eliminó el área");
        assert_eq!(tree.focused(), None, "el borrado limpia el foco");
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.ime_request_serial(), 0, "no hay click en un id muerto");
        assert_eq!(input.active_touch(), None);
        assert!(outcome.repaint, "la limpieza de hover pide frame");
    }

    // ------------------------------------------------------------------
    // T20. Cancel sobre un `TextField` distinto del enfocado: se conserva el
    //      foco/IME ANTERIOR (el Started no lo robó y el cancel no lo toca).
    // ------------------------------------------------------------------
    #[test]
    fn touch_cancel_on_text_field_keeps_previous_focus_and_ime() {
        let (mut tree, _root, _scroller, _inside, outside) = text_fields_inside_outer_scroller();
        tree.set_focus(Some(outside.widget()));
        assert_eq!(tree.ime_active(), Some(outside.widget()));
        let serial = tree.ime_request_serial();

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 35, 150.0, 18.0),
        );
        assert_eq!(
            tree.focused(),
            Some(outside.widget()),
            "el Started sobre otro editor no roba el foco"
        );
        let outcome = feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 35, 150.0, 18.0),
        );
        assert_eq!(
            tree.focused(),
            Some(outside.widget()),
            "cancel conserva el foco anterior"
        );
        assert_eq!(
            tree.ime_active(),
            Some(outside.widget()),
            "cancel conserva el IME anterior"
        );
        assert_eq!(tree.ime_request_serial(), serial);
        assert_eq!(input.active_touch(), None, "el gesto se cerró");
        assert_eq!(input.hover(), None, "el hover se limpió");
        assert!(outcome.repaint, "había hover que limpiar → repaint");
    }

    // ==================================================================
    // Fase 6: TECLADO v1. El foco vive en el WidgetTree (click-to-focus)
    // y el ruteo de teclas es un no-op seguro cuando no hay foco.
    // ==================================================================

    /// `route_key` con un árbol SIN foco no rompe y no consume la tecla;
    /// `KeyboardState`/`InputState::modifiers` arrancan en el valor neutro.
    #[test]
    fn route_key_without_focus_is_a_safe_no_op() {
        let mut tree = WidgetTree::new();
        let _root = tree.create_widget(None, Style::default(), Paint::None);
        assert_eq!(tree.focused(), None, "árbol recién creado: sin foco");

        let keyboard = KeyboardState::new();
        assert_eq!(
            keyboard.modifiers(),
            KeyModifiers::default(),
            "sin ModifiersChanged no hay modificadores pulsados"
        );
        let input = InputState::new();
        assert_eq!(
            input.modifiers(),
            KeyModifiers::default(),
            "el acceso de lectura expone el estado neutro"
        );

        let info = KeyInfo {
            key: EngineKey::Character('a'),
            text: Some('a'),
            modifiers: KeyModifiers::default(),
        };
        assert!(
            !crate::keyboard::route_key(&mut tree, &info),
            "sin foco no hay handler que consuma la tecla"
        );
        assert_eq!(tree.focused(), None, "el ruteo no inventa un foco");
    }

    // ------------------------------------------------------------------
    // U2b-2a: un listener aditivo de click/hover (sin slot primario) también
    // participa en el routing real de input.
    // ------------------------------------------------------------------

    #[test]
    fn listener_route_click_only_listener_receives_click() {
        let (mut tree, _root, a, _b) = overlap_tree();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.add_click_listener(a, Box::new(move |_, _| clicks_in.set(clicks_in.get() + 1)));
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks.get(),
            1,
            "solo un add_click_listener: press+release reales lo invocan"
        );
    }

    #[test]
    fn listener_route_hover_only_listener_gets_enter_leave() {
        let (mut tree, _root, a, _b) = overlap_tree();
        let log = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let enter = log.clone();
        tree.add_hover_enter_listener(a, Box::new(move |_, _| enter.borrow_mut().push("enter")));
        let leave = log.clone();
        tree.add_hover_leave_listener(a, Box::new(move |_, _| leave.borrow_mut().push("leave")));
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(25.0, 50.0));
        feed(&mut input, &mut tree, &cursor_moved(120.0, 50.0));
        assert_eq!(
            *log.borrow(),
            ["enter", "leave"],
            "solo listeners de hover: la ruta real entrega enter y leave"
        );
    }

    // ==================================================================
    // Fase 7: BUBBLING v1 (click/hover/cursor resueltos al ancestro con
    // handler). El HIT-TEST no cambia (sigue devolviendo el topmost, p. ej.
    // el label del botón); lo que cambia es el DOMINIO DE DISPATCH. El FOCO
    // sigue yendo al hit CRUDO (click-to-focus: los TextField se enfocan al
    // pulsar su propio texto).
    // ==================================================================

    /// Botón + label: raíz 400×300 (fila) → botón 200×100 en (0,0) con
    /// label 100×50 en su esquina. El label es el topmost en (50,25); el
    /// padding del botón en (150,50) cae en el contenedor pero FUERA del
    /// label (rects half-open).
    fn button_with_label() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let button = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::Solid {
                color: [0.2, 0.4, 0.8, 1.0],
            },
        );
        let label = tree.create_widget(
            Some(button),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(50.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 25.0]), Some(label));
        assert_eq!(hit_test(&tree, VIEWPORT, [150.0, 50.0]), Some(button));
        (tree, root, button, label)
    }

    /// Dos botones en fila: A 200×100 en (0,0) y B 200×100 en (200,0), cada
    /// uno con un label 100×50 en su esquina. Devuelve (tree, root, a, b,
    /// label_de_a). Igual que en `button_with_label`, el label de A es el
    /// topmost en (50,25): el hit-test devuelve el HIJO y el dispatch
    /// resuelve al ancestro con handler.
    fn two_buttons_with_labels() -> (WidgetTree, WidgetId, WidgetId, WidgetId, WidgetId) {
        fn make_button(tree: &mut WidgetTree, root: WidgetId) -> (WidgetId, WidgetId) {
            let container = tree.create_widget(
                Some(root),
                Style {
                    size: taffy::Size {
                        width: length(200.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
            let label = tree.create_widget(
                Some(container),
                Style {
                    size: taffy::Size {
                        width: length(100.0),
                        height: length(50.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
            (container, label)
        }

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let (a, label_a) = make_button(&mut tree, root);
        let (b, _label_b) = make_button(&mut tree, root);
        assert!(tree.compute_layout(root, vp()));
        // (50,25) cae dentro del LABEL de A → topmost (contrato del hit-test,
        // coherente con `button_with_label`).
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 25.0]), Some(label_a));
        // (350,50) cae en el PADDING de B (fuera de su label) → contenedor B.
        assert_eq!(hit_test(&tree, VIEWPORT, [350.0, 50.0]), Some(b));
        (tree, root, a, b, label_a)
    }

    /// Lista scrolleable 400×200 con un botón (400×100) + label (100×50) y
    /// un relleno de 200 extra: content 300 → `scroll_max` 100. El label del
    /// botón es el topmost en (50,25).
    fn scrollable_with_button_label() -> (WidgetTree, WidgetId, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(400.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let button = tree.create_widget(
            Some(list),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let label = tree.create_widget(
            Some(button),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(50.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(list),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(list), [0.0, 100.0]);
        (tree, root, list, button, label)
    }

    // ------------------------------------------------------------------
    // B1. Click sobre el label (hijo sin handlers) → handler del contenedor
    //     UNA vez. El hit-test sigue devolviendo el hijo (topmost).
    // ------------------------------------------------------------------
    #[test]
    fn click_on_button_label_child_fires_container_handler_once() {
        let (mut tree, _root, button, label) = button_with_label();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let mut input = InputState::new();

        // Contrato del hit-test intacto: devuelve el HIJO topmost.
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 25.0]), Some(label));

        feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks.get(),
            1,
            "press+release sobre el label → click del contenedor UNA vez"
        );
    }

    // ------------------------------------------------------------------
    // B2. Press en el label de A + release en B → 0; press en el label de A
    //     + release en el PADDING de A → mismo ancestro resuelto → 1.
    // ------------------------------------------------------------------
    #[test]
    fn press_on_button_a_release_on_button_b_does_not_fire() {
        let (mut tree, _root, a, b, label_a) = two_buttons_with_labels();
        let clicks_a = Rc::new(Cell::new(0u32));
        let clicks_a_in = clicks_a.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| clicks_a_in.set(clicks_a_in.get() + 1)),
        );
        let clicks_b = Rc::new(Cell::new(0u32));
        let clicks_b_in = clicks_b.clone();
        tree.set_on_click(
            b,
            Box::new(move |_tree, _id| clicks_b_in.set(clicks_b_in.get() + 1)),
        );
        let mut input = InputState::new();

        // Contrato del hit-test intacto: el press en (50,25) aterriza en el
        // LABEL de A (topmost); el bubbling debe resolverlo al contenedor A.
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 25.0]), Some(label_a));

        // Press sobre el label de A, release sobre el rect de B (fuera del
        // label de B): objetivos resueltos distintos → sin click.
        feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(350.0, 50.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks_a.get(), 0, "release en B no dispara el click de A");
        assert_eq!(clicks_b.get(), 0, "B no hereda el press de A");

        // Press sobre el label de A, release sobre el PADDING de A: ambos
        // resuelven al contenedor A → SÍ dispara (una vez).
        feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(150.0, 50.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks_a.get(),
            1,
            "label→padding dentro del MISMO botón → click del contenedor"
        );
        assert_eq!(clicks_b.get(), 0);
    }

    /// Botón a pantalla completa dentro de una página que se puede ocultar.
    fn hideable_button() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let full = || Style {
            size: taffy::Size {
                width: length(200.0),
                height: length(200.0),
            },
            ..Style::default()
        };
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let page = tree.create_widget(Some(root), full(), Paint::None);
        let button = tree.create_widget(Some(page), full(), Paint::None);
        assert!(tree.compute_layout(root, vp()));
        (tree, root, page, button)
    }

    fn hide(tree: &mut WidgetTree, id: WidgetId) {
        let mut style = tree.style(id).clone();
        style.display = Display::None;
        tree.set_style(id, style);
    }

    /// La página se cubre con el dedo apoyado: soltar no activa el control que
    /// ya no se ve, aunque el puntero no se haya movido.
    #[test]
    fn p049_tap_released_after_hiding_the_target_does_not_click() {
        let (mut tree, root, page, button) = hideable_button();
        let clicks = Rc::new(Cell::new(0));
        let count = Rc::clone(&clicks);
        tree.set_on_click(button, Box::new(move |_, _| count.set(count.get() + 1)));
        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 1, 50.0, 50.0),
        );
        hide(&mut tree, page);
        assert!(tree.compute_layout(root, vp()));
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 1, 50.0, 50.0),
        );
        assert_eq!(clicks.get(), 0);
        assert_eq!(tree.focused(), None);
    }

    /// Igual con ratón: la excepción por reflow (puntero quieto, layout nuevo)
    /// no alcanza a un control oculto.
    #[test]
    fn p049_mouse_released_after_hiding_the_target_does_not_click() {
        let (mut tree, root, page, button) = hideable_button();
        let clicks = Rc::new(Cell::new(0));
        let count = Rc::clone(&clicks);
        tree.set_on_click(button, Box::new(move |_, _| count.set(count.get() + 1)));
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        hide(&mut tree, page);
        assert!(tree.compute_layout(root, vp()));
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 0);
    }

    /// El plazo de una pulsación larga vence sobre un control ya oculto.
    #[test]
    fn p049_long_press_on_a_hidden_target_is_cancelled() {
        let (mut tree, _root, page, button) = hideable_button();
        let fired = Rc::new(Cell::new(0));
        let count = Rc::clone(&fired);
        tree.set_on_long_press(button, Box::new(move |_, _| count.set(count.get() + 1)));
        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 1, 50.0, 50.0),
        );
        let deadline = input.next_touch_long_press_deadline().expect("armada");
        hide(&mut tree, page);
        input.poll_touch_long_press(&mut tree, deadline);
        assert_eq!(fired.get(), 0);
        assert_eq!(input.next_touch_long_press_deadline(), None);
    }

    #[test]
    fn captured_click_survives_layout_shift_during_ime_hide() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        let button = tree.create_widget(
            Some(root),
            Style {
                position: taffy::Position::Absolute,
                inset: taffy::Rect {
                    left: length(0.0),
                    top: length(60.0),
                    ..taffy::Rect::auto()
                },
                size: taffy::Size {
                    width: length(200.0),
                    height: length(50.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(button, true);
        assert!(tree.compute_layout(root, vp()));
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        assert!(tree.dispatch_ime(&crate::config::ImeEvent::Preedit {
            text: "hola".into(),
            cursor: Some((4, 4)),
        }));
        assert!(field.state().borrow().preedit().is_some());
        let clicks = Rc::new(Cell::new(0));
        let clicks_in = clicks.clone();
        let restore_focus = field.widget();
        tree.set_on_click(
            button,
            Box::new(move |tree, _id| {
                clicks_in.set(clicks_in.get() + 1);
                tree.set_focus(Some(restore_focus));
            }),
        );
        let mut input = InputState::new();

        // Press at the button's screen position blurs the composing editor.
        feed(&mut input, &mut tree, &cursor_moved(50.0, 75.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), Some(button));
        assert_eq!(tree.ime_active(), None);
        assert!(field.state().borrow().preedit().is_none());
        // Simulate the real IME-hide consequence: adjustResize/insets moves
        // the captured button before the matching release is delivered.
        let mut shifted = tree.style(button).clone();
        shifted.position = taffy::Position::Absolute;
        shifted.inset.top = length(120.0);
        tree.set_style(button, shifted);
        assert!(tree.compute_layout(root, vp()));
        assert_ne!(hit_test(&tree, VIEWPORT, [50.0, 75.0]), Some(button));

        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks.get(),
            1,
            "layout movement must not lose the captured tap"
        );
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "close handler can restore focus"
        );
    }

    #[test]
    fn captured_click_is_cancelled_after_real_pointer_motion_outside_slop() {
        let (mut tree, _root, button, _label) = button_with_label();
        let clicks = Rc::new(Cell::new(0));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        feed(&mut input, &mut tree, &press());
        // > TOUCH_TAP_MAX_DISTANCE and outside the original button bounds.
        feed(&mut input, &mut tree, &cursor_moved(250.0, 25.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 0, "real movement outside the button cancels");
    }

    // ------------------------------------------------------------------
    // B3. Hover: entrar al label dispara enter del contenedor UNA vez;
    //     moverse label↔padding dentro del mismo botón no genera churn;
    //     salir dispara leave del contenedor UNA vez.
    // ------------------------------------------------------------------
    #[test]
    fn hover_over_label_fires_container_enter_and_stable_within_button() {
        let (mut tree, _root, button, label) = button_with_label();
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let enter_log = log.clone();
        tree.set_on_hover_enter(
            button,
            Box::new(move |_tree, _id| {
                enter_log.borrow_mut().push("enter".to_string());
            }),
        );
        let leave_log = log.clone();
        tree.set_on_hover_leave(
            button,
            Box::new(move |_tree, _id| {
                leave_log.borrow_mut().push("leave".to_string());
            }),
        );
        let mut input = InputState::new();

        // Entrar al LABEL: enter del contenedor (el label no tiene handlers).
        let outcome = feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        assert_eq!(*log.borrow(), ["enter".to_string()]);
        assert!(outcome.repaint);
        assert_eq!(input.hover(), Some(button), "el estado guarda el RESUELTO");
        assert_eq!(
            hit_test(&tree, VIEWPORT, [50.0, 25.0]),
            Some(label),
            "el hit-test sigue crudo"
        );

        // label → padding del MISMO botón y de vuelta: sin enter/leave.
        let outcome = feed(&mut input, &mut tree, &cursor_moved(150.0, 50.0));
        assert_eq!(outcome, InputOutcome::NOTHING, "mismo ancestro → nada");
        let outcome = feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        assert_eq!(outcome, InputOutcome::NOTHING, "mismo ancestro → nada");
        assert_eq!(*log.borrow(), ["enter".to_string()], "sin churn interno");

        // Salir a la raíz (sin handlers): leave del contenedor UNA vez.
        feed(&mut input, &mut tree, &cursor_moved(350.0, 250.0));
        assert_eq!(
            *log.borrow(),
            ["enter".to_string(), "leave".to_string()],
            "salir del botón dispara el leave del contenedor"
        );
    }

    // ------------------------------------------------------------------
    // B4. Cursor: el label de un botón clicable indica Pointer (semántica
    //     RESUELTA); un widget sin ancestro interactivo sigue Default.
    // ------------------------------------------------------------------
    #[test]
    fn pointer_cursor_over_clickable_label() {
        let (mut tree, _root, button, label) = button_with_label();
        tree.set_on_click(button, Box::new(|_tree, _id| {}));
        let mut input = InputState::new();

        let outcome = feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 25.0]), Some(label));
        assert!(
            outcome.cursor_changed,
            "Default → Pointer es una transición reportada"
        );
        assert_eq!(
            input.cursor_icon(),
            CursorIcon::Pointer,
            "el label del botón GANA el pointer por su ancestro con handler"
        );

        // Sobre la raíz: sin handler de click ni scrolleable en la cadena.
        let outcome = feed(&mut input, &mut tree, &cursor_moved(350.0, 250.0));
        assert!(outcome.cursor_changed);
        assert_eq!(input.cursor_icon(), CursorIcon::Default);
    }

    // ------------------------------------------------------------------
    // B5. Tap táctil sobre el label → click del contenedor UNA vez; el
    //     click-to-focus táctil se aplica en el Ended (tap confirmado) y
    //     sigue yendo al hit CRUDO (label), no al contenedor resuelto.
    // ------------------------------------------------------------------
    #[test]
    fn touch_tap_on_label_fires_container_click() {
        let (mut tree, _root, button, label) = button_with_label();
        tree.set_focusable(label, true);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let mut input = InputState::new();

        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 11, 50.0, 25.0),
        );
        assert_eq!(
            tree.focused(),
            None,
            "el Started no enfoca: el click-to-focus se difiere al Ended"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 11, 50.0, 25.0),
        );
        assert_eq!(
            tree.focused(),
            Some(label),
            "el tap confirmado enfoca el HIT CRUDO (no el resuelto)"
        );
        assert_eq!(
            clicks.get(),
            1,
            "tap sobre el label → click del contenedor UNA vez"
        );
        assert_eq!(input.active_touch(), None, "el gesto se cerró");
        assert_eq!(input.hover(), None, "levantar el dedo limpia el hover");
    }

    // ------------------------------------------------------------------
    // B6. Pan táctil desde el label de un botón DENTRO de un scrolleable:
    //     supera el slop → pan del contenedor (el press crudo sube por su
    //     cadena) y NUNCA click, aunque el label resuelva al botón.
    // ------------------------------------------------------------------
    #[test]
    fn touch_pan_from_label_inside_scrollable_pans_without_click() {
        let (mut tree, _root, list, button, label) = scrollable_with_button_label();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let mut input = InputState::new();

        assert_eq!(hit_test(&tree, VIEWPORT, [50.0, 25.0]), Some(label));
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 12, 50.0, 25.0),
        );
        // Drag hacia ARRIBA 20 px (> slop 8): dy −20 → offset +20.
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 12, 50.0, 5.0),
        );
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 20.0],
            "el pan engancha el scrolleable de la cadena del press crudo"
        );
        feed(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 12, 50.0, 5.0),
        );
        assert_eq!(clicks.get(), 0, "un pan NUNCA termina en click");
        assert!(!tree.needs_layout(vp()), "el pan NO invalida el layout");
    }

    // ------------------------------------------------------------------
    // B7. Contrato de foco CRUDO: press sobre el HIJO (label sin handlers)
    //     → focused() == el HIJO, no el contenedor resuelto (los TextField
    //     dependen de enfocarse al pulsar su propio texto), y el click al
    //     soltar sobre el mismo botón dispara al contenedor UNA vez.
    //     Regresión: el click directo sobre un widget con handler sigue
    //     disparándose exactamente 1 vez.
    // ------------------------------------------------------------------
    #[test]
    fn focus_stays_on_raw_hit() {
        let (mut tree, _root, button, label) = button_with_label();
        tree.set_focusable(label, true);
        tree.set_focusable(button, true);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let mut input = InputState::new();

        // Press sobre el LABEL (sin handler propio): el FOCO va al hit
        // CRUDO — no al contenedor resuelto: los TextField dependen de
        // enfocarse al pulsar su propio texto.
        feed(&mut input, &mut tree, &cursor_moved(50.0, 25.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(label),
            "el foco sigue al hit CRUDO, no al resuelto"
        );
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 1, "exactamente una invocación por click");

        // Release extra sin press pendiente: no re-invoca.
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 1, "el click dispara una sola vez");

        // Click DIRECTO sobre el widget CON handler (padding del botón):
        // foco en el botón y otra invocación única.
        feed(&mut input, &mut tree, &cursor_moved(150.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), Some(button));
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 2, "un click más, ni uno de más");
    }

    // ==================================================================
    // Fase 9: DRAG & DROP v1 de RATÓN (D1–D7). La máquina táctil NO se
    // toca: esta máquina generaliza el patrón slop del tap al ciclo
    // press→move→release del mouse. Eventos 100% sintéticos
    // (`DeviceId::dummy()`, escala 1: físico == lógico).
    // ==================================================================

    /// Tarjeta draggable estándar: raíz fila 400×300 + widget 100×100 en
    /// (0,0), `Paint::None` (hittable sin pintar). El press de referencia
    /// es (50, 50) (dentro de la tarjeta).
    fn drag_card() -> (WidgetTree, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let card = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        (tree, root, card)
    }

    /// Registro de UN evento de drag recibido por el handler: fase,
    /// posición, deltas y modificadores del `DragInfo` EXACTO que llegó.
    #[derive(Debug)]
    struct DragRecord {
        phase: DragPhase,
        position: [f32; 2],
        delta: [f32; 2],
        total: [f32; 2],
        modifiers: KeyModifiers,
    }

    /// Instala en `id` un handler `on_drag` que acumula `DragRecord`s en el
    /// log compartido (mismo patrón `Rc<RefCell>` de las baterías H/T/B).
    fn record_drags(tree: &mut WidgetTree, id: WidgetId, log: &Rc<RefCell<Vec<DragRecord>>>) {
        let log = log.clone();
        tree.set_on_drag(
            id,
            Box::new(move |_tree, info| {
                log.borrow_mut().push(DragRecord {
                    phase: info.phase,
                    position: info.position,
                    delta: info.delta,
                    total: info.total,
                    modifiers: info.modifiers,
                });
            }),
        );
    }

    // ------------------------------------------------------------------
    // D1. Ciclo completo: press, 2 px (bajo el slop: nada), 6 px (Started
    //     con delta/total en cero), +5 px (Moved con delta/total exactos),
    //     release (Ended: delta INCREMENTAL desde el último evento de ESTE
    //     drag — cero aquí, el release llega sin movimiento; total desde el
    //     inicio). Fases en orden y valores EXACTOS.
    // ------------------------------------------------------------------
    #[test]
    fn drag_starts_after_slop_and_fires_started_moved_ended() {
        let (mut tree, _root, card) = drag_card();
        let log = Rc::new(RefCell::new(Vec::<DragRecord>::new()));
        record_drags(&mut tree, card, &log);
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());

        // 2 px (< slop 4): todavía nada.
        feed(&mut input, &mut tree, &cursor_moved(52.0, 50.0));
        assert!(
            log.borrow().is_empty(),
            "2 px no superan el slop: sin eventos de drag"
        );

        // 6 px desde el inicio (≥ slop 4): Started con delta/total en cero.
        let outcome = feed(&mut input, &mut tree, &cursor_moved(56.0, 50.0));
        assert_eq!(log.borrow().len(), 1, "el slop se superó: Started");
        assert_eq!(log.borrow()[0].phase, DragPhase::Started);
        assert_eq!(log.borrow()[0].position, [56.0, 50.0]);
        assert_eq!(log.borrow()[0].delta, [0.0, 0.0], "Started: delta en cero");
        assert_eq!(log.borrow()[0].total, [0.0, 0.0], "Started: total en cero");
        assert!(outcome.repaint, "un drag que arranca repinta");

        // +5 px desde la última posición: Moved con delta/total exactos.
        feed(&mut input, &mut tree, &cursor_moved(61.0, 50.0));
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[1].phase, DragPhase::Moved);
        assert_eq!(
            log.borrow()[1].delta,
            [5.0, 0.0],
            "delta DESDE el último evento"
        );
        assert_eq!(log.borrow()[1].total, [11.0, 0.0], "total DESDE el inicio");

        // Release: Ended con delta INCREMENTAL (semántica documentada: delta
        // desde el evento anterior de ESTE drag) — sin movimiento entre el
        // último Moved y el release, el delta es cero; el total sigue
        // acumulado desde el inicio.
        feed(&mut input, &mut tree, &release());
        assert_eq!(log.borrow().len(), 3);
        assert_eq!(log.borrow()[2].phase, DragPhase::Ended);
        assert_eq!(
            log.borrow()[2].delta,
            [0.0, 0.0],
            "Ended: delta incremental (sin movimiento desde el último Moved)"
        );
        assert_eq!(
            log.borrow()[2].total,
            [11.0, 0.0],
            "Ended: total desde start"
        );
    }

    // ------------------------------------------------------------------
    // D2. press + drift CORTO (2 px < slop) + release = SIN drag y el click
    //     del widget SÍ se dispara: el ciclo degrada a click normal (el
    //     patrón de click queda intacto).
    // ------------------------------------------------------------------
    #[test]
    fn small_press_release_is_click_not_drag() {
        let (mut tree, _root, card) = drag_card();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            card,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let log = Rc::new(RefCell::new(Vec::<DragRecord>::new()));
        record_drags(&mut tree, card, &log);
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(52.0, 50.0)); // 2 px < slop
        feed(&mut input, &mut tree, &release());
        assert!(
            log.borrow().is_empty(),
            "sin superar el slop no hay NINGÚN evento de drag"
        );
        assert_eq!(clicks.get(), 1, "el ciclo fue un click normal");
    }

    // ------------------------------------------------------------------
    // D3. Widget con on_click Y on_drag: un drag completo dispara las tres
    //     fases pero el contador de click queda en 0 (el drag activo
    //     SUPRIME el click de su ciclo).
    // ------------------------------------------------------------------
    #[test]
    fn drag_suppresses_click_of_the_same_cycle() {
        let (mut tree, _root, card) = drag_card();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            card,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let log = Rc::new(RefCell::new(Vec::<DragRecord>::new()));
        record_drags(&mut tree, card, &log);
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(56.0, 50.0)); // Started
        feed(&mut input, &mut tree, &cursor_moved(61.0, 50.0)); // Moved
        feed(&mut input, &mut tree, &release()); // Ended
        assert_eq!(
            log.borrow().iter().map(|r| r.phase).collect::<Vec<_>>(),
            [DragPhase::Started, DragPhase::Moved, DragPhase::Ended],
            "drag completo: tres fases en orden"
        );
        assert_eq!(
            clicks.get(),
            0,
            "el drag activo SUPRIME el click de su ciclo"
        );
    }

    // ------------------------------------------------------------------
    // D4. CAPTURA: press sobre la tarjeta y salto LEJOS de sus bounds
    //     (dentro de la ventana) → el Moved sigue llegando al widget
    //     ORIGINAL con el total acumulado desde el inicio; el release
    //     fuera también cierra con Ended.
    // ------------------------------------------------------------------
    #[test]
    fn drag_capture_continues_outside_widget_bounds() {
        let (mut tree, _root, card) = drag_card();
        let log = Rc::new(RefCell::new(Vec::<DragRecord>::new()));
        record_drags(&mut tree, card, &log);
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(56.0, 50.0)); // Started
        // El cursor salta a (300, 250): muy fuera de la tarjeta (0..100).
        feed(&mut input, &mut tree, &cursor_moved(300.0, 250.0));
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(
            log.borrow()[1].phase,
            DragPhase::Moved,
            "el Moved llega al widget CAPTURADO, no al de abajo del cursor"
        );
        assert_eq!(log.borrow()[1].delta, [244.0, 200.0], "delta del salto");
        assert_eq!(
            log.borrow()[1].total,
            [250.0, 200.0],
            "el total acumula desde el inicio fuera de los bounds"
        );
        // Release fuera: Ended con el total acumulado (sin click: suprimido).
        feed(&mut input, &mut tree, &release());
        assert_eq!(log.borrow().len(), 3);
        assert_eq!(log.borrow()[2].phase, DragPhase::Ended);
        assert_eq!(log.borrow()[2].total, [250.0, 200.0]);
    }

    // ------------------------------------------------------------------
    // D5. CursorLeft DURANTE un drag activo: COMMIT (v1) — Ended en la
    //     última posición conocida (winit no entrega release fuera de la
    //     ventana), estado limpio; un release posterior NO dispara Ended
    //     de nuevo NI el click del ciclo (suprimido).
    // ------------------------------------------------------------------
    #[test]
    fn cursor_left_during_drag_commits_ended() {
        let (mut tree, _root, card) = drag_card();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            card,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let log = Rc::new(RefCell::new(Vec::<DragRecord>::new()));
        record_drags(&mut tree, card, &log);
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(56.0, 50.0)); // Started
        assert_eq!(log.borrow().len(), 1);

        // CursorLeft: commit del gesto en la última posición conocida.
        feed(&mut input, &mut tree, &cursor_left());
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[1].phase, DragPhase::Ended);
        assert_eq!(
            log.borrow()[1].position,
            [56.0, 50.0],
            "Ended en la ÚLTIMA posición conocida"
        );
        assert_eq!(log.borrow()[1].delta, [0.0, 0.0]);
        assert_eq!(log.borrow()[1].total, [6.0, 0.0], "total desde el inicio");
        assert_eq!(input.hover(), None, "el hover se limpió igual");

        // Release posterior: NI Ended duplicado NI click (suprimido).
        feed(&mut input, &mut tree, &release());
        assert_eq!(log.borrow().len(), 2, "el Ended no se dispara dos veces");
        assert_eq!(clicks.get(), 0, "el click del ciclo quedó suprimido");
    }

    // ------------------------------------------------------------------
    // D6. Widget SIN on_drag (pero con on_click): press / cruzar el slop /
    //     release → cero drags (no hay captura en la cadena) y el click
    //     normal se dispara UNA vez.
    // ------------------------------------------------------------------
    #[test]
    fn no_drag_handler_no_drag_events() {
        let (mut tree, _root, card) = drag_card();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            card,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let mut input = InputState::new();

        // Ni la tarjeta ni su cadena tienen on_drag: presionar, cruzar el
        // slop (6 px) y soltar sobre el widget = click normal, una vez.
        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(56.0, 50.0));
        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(
            clicks.get(),
            1,
            "sin on_drag en la cadena no hay captura: click normal"
        );
    }

    // ------------------------------------------------------------------
    // D7. El DragInfo lleva SIEMPRE los modificadores VIGENTES del estado
    //     de teclado al construirse: con Shift activo, las tres fases
    //     (Started/Moved/Ended) llegan con modifiers.shift == true.
    // ------------------------------------------------------------------
    #[test]
    fn drag_receives_shift_modifier() {
        let (mut tree, _root, card) = drag_card();
        let log = Rc::new(RefCell::new(Vec::<DragRecord>::new()));
        record_drags(&mut tree, card, &log);
        let mut input = InputState::new();

        // Los `Modifiers` de winit no se pueden construir con estado custom
        // desde fuera (campos pub(crate)): se fija el estado interno del
        // teclado DIRECTAMENTE — el mismo que un `ModifiersChanged` real
        // alimenta vía `set_modifiers`.
        input.keyboard.set_modifiers(KeyModifiers {
            shift: true,
            ..KeyModifiers::default()
        });
        assert!(input.modifiers().shift, "precondición: Shift activo");

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(56.0, 50.0)); // Started
        feed(&mut input, &mut tree, &cursor_moved(62.0, 50.0)); // Moved
        feed(&mut input, &mut tree, &release()); // Ended

        assert_eq!(log.borrow().len(), 3, "Started + Moved + Ended");
        for record in log.borrow().iter() {
            assert!(
                record.modifiers.shift,
                "cada DragInfo lleva los modificadores vigentes al construirse"
            );
            assert!(!record.modifiers.ctrl, "solo Shift: sin ctrl");
            assert!(!record.modifiers.alt, "solo Shift: sin alt");
            assert!(!record.modifiers.cmd, "solo Shift: sin cmd");
        }
    }

    // ------------------------------------------------------------------
    // F10a. Routing AXIS-AWARE de la rueda: cada eje del delta busca su
    //     PROPIO contenedor (el primer scrolleable de la cadena con overflow
    //     real en ese eje). Un scrollable solo-X absorbe la rueda
    //     horizontal; su eje sin overflow no se come la rueda vertical (la
    //     descarta o la deja subir a otro contenedor). Ahora el pan táctil
    //     usa el MISMO routing por eje.
    // ------------------------------------------------------------------

    /// Scrollable HORIZONTAL (fila con overflow solo X): la rueda con
    /// componente X scrollea `offset[0]` con el MISMO signo y clamp del eje
    /// vertical; la componente Y del mismo fixture se descarta (sin
    /// contenedor con overflow Y en la cadena).
    #[test]
    fn wheel_horizontal_line_delta_scrolls_x_axis() {
        let (mut tree, _root, row, _items) = scroll_row();
        let mut input = InputState::new();

        // Punto sobre el primer item (x 0..100, y 0..200) → cadena item→row.
        feed(&mut input, &mut tree, &cursor_moved(50.0, 100.0));
        // LineDelta x=1.0 (scroll hacia la izquierda) → offset_x −48 → clamp
        // a 0 (ya 0): sin cambio efectivo → sin repaint. El eje Y del
        // evento (0) no encuentra contenedor y se descarta.
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(1.0, 0.0));
        assert_eq!(tree.scroll_offset(row), [0.0, 0.0], "clamp a 0 en el tope");
        assert_eq!(outcome, InputOutcome::NOTHING);

        // x=−2.0 (scroll a la derecha) → offset_x 0 + 2·48 = 96, con repaint.
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(-2.0, 0.0));
        assert_eq!(tree.scroll_offset(row), [96.0, 0.0]);
        assert!(outcome.repaint && !outcome.cursor_changed);

        // Delta grande hacia la derecha: el clamp superior absorbe el exceso.
        feed(&mut input, &mut tree, &wheel_lines_xy(-100.0, 0.0));
        assert_eq!(tree.scroll_offset(row), [300.0, 0.0], "clamp a max");

        // Ya en el tope, seguir scrolleando a la derecha no repinta.
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(-1.0, 0.0));
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "sin cambio efectivo → sin repaint"
        );

        // Rueda VERTICAL sobre el scrollable solo-X: el eje Y se DESCARTA
        // (ningún contenedor de la cadena tiene overflow Y; antes del F10a
        // se aplicaba igual y el clamp lo comía — mismo visible, pero el
        // contrato ahora es explícito). El offset X queda intacto.
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(0.0, -3.0));
        assert_eq!(
            tree.scroll_offset(row),
            [300.0, 0.0],
            "el eje Y no movió nada"
        );
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "eje sin contenedor → descartado"
        );

        // Contrato §1: el scroll por wheel jamás pide re-layout.
        assert!(!tree.needs_layout(vp()));
    }

    /// Espejo horizontal del PixelDelta (~H13): px FÍSICOS → lógicos con el
    /// scale factor en el eje X (misma convención de signo y clamp).
    #[test]
    fn wheel_pixel_delta_horizontal_divides_by_scale() {
        let (mut tree, _root, row, _items) = scroll_row();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 100.0)); // sobre items[0]

        // PixelDelta(−96, 0) FÍSICOS a escala 2 → −48 LÓGICOS → offset_x +48.
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(-96.0, 0.0), 2.0);
        assert_eq!(tree.scroll_offset(row), [48.0, 0.0]);
        assert!(outcome.repaint && !outcome.cursor_changed);

        // PixelDelta(+48, 0) físicos a escala 2 → +24 lógicos → offset_x
        // baja a 24 (x>0 = hacia la izquierda: MISMO signo que LineDelta).
        input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(48.0, 0.0), 2.0);
        assert_eq!(tree.scroll_offset(row), [24.0, 0.0]);

        // CONTRASTE: el mismo evento físico a escala 1 mueve el doble.
        input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(-48.0, 0.0), 1.0);
        assert_eq!(tree.scroll_offset(row), [72.0, 0.0]);

        // Delta gigante hacia la derecha → clamp al max (300); repetirlo no
        // tiene efecto visible → sin repaint (el clamp absorbe).
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(-1.0e6, 0.0), 1.0);
        assert_eq!(tree.scroll_offset(row), [300.0, 0.0]);
        assert!(outcome.repaint);
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(-1.0e6, 0.0), 1.0);
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "clamp absorbe → sin repaint"
        );

        // Y hacia la izquierda en el tope inferior (offset 300 no puede
        // bajar de 0 con signo positivo): primero baja a 0 con repaint,
        // luego absorbe.
        let outcome =
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(1.0e6, 0.0), 1.0);
        assert_eq!(tree.scroll_offset(row), [0.0, 0.0]);
        assert!(outcome.repaint);
        assert_eq!(
            input.handle_window_event(&mut tree, VIEWPORT, &wheel_pixels(1.0e6, 0.0), 1.0),
            InputOutcome::NOTHING
        );
    }

    /// Routing con contenedores DISTINTOS por eje: OUTER horizontal (overflow
    /// solo X) que CONTIENE un INNER vertical (overflow solo Y). Sobre el
    /// inner: la rueda vertical scrollea el INNER, la horizontal SALTA el
    /// inner (sin overflow X) y scrollea el OUTER — el delta ya no se pierde
    /// — y la diagonal reparte cada eje a su contenedor en UN solo evento.
    #[test]
    fn axis_aware_routing_nested_horizontal_outer_vertical_inner() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        // OUTER: fila 200×200 scrolleable, SOLO overflow X (inner 100 +
        // tail 200 = 300 de contenido → max [100, 0]).
        let outer = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Row,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        // INNER: columna 100×100 scrolleable, SOLO overflow Y (3 items de
        // 100 → contenido 300 → max [0, 200]).
        let inner = tree.create_widget(
            Some(outer),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..3 {
            tree.create_widget(
                Some(inner),
                Style {
                    size: taffy::Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
        // Tail hermano del inner (200×100): da el overflow X al outer SIN
        // darle overflow Y (altura 100 < viewport 200).
        tree.create_widget(
            Some(outer),
            Style {
                size: taffy::Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(outer, true);
        tree.set_scrollable(inner, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(outer), [100.0, 0.0]);
        assert_eq!(tree.scroll_max(inner), [0.0, 200.0]);

        let mut input = InputState::new();
        // Hit sobre el primer item del inner (x 0..100, y 0..100): la cadena
        // item→inner→outer contiene ambos contenedores.
        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));

        // (1) Rueda VERTICAL sobre el inner: el eje Y lo absorbe el INNER
        //     (primer scrollable con overflow Y), el outer NO se mueve.
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(0.0, -1.0));
        assert_eq!(
            tree.scroll_offset(inner),
            [0.0, 48.0],
            "el inner scrollea en Y"
        );
        assert_eq!(
            tree.scroll_offset(outer),
            [0.0, 0.0],
            "el outer NO se movió"
        );
        assert!(outcome.repaint);

        // (2) Rueda HORIZONTAL sobre el inner: el eje X SALTA el inner (sin
        //     overflow X) y scrollea el OUTER — antes del F10a este delta se
        //     PERDÍA clampeado a 0 dentro del inner.
        tree.set_scroll_offset(inner, [0.0, 0.0]);
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(-1.0, 0.0));
        assert_eq!(
            tree.scroll_offset(outer),
            [48.0, 0.0],
            "el outer scrollea en X"
        );
        assert_eq!(
            tree.scroll_offset(inner),
            [0.0, 0.0],
            "el inner NO se movió"
        );
        assert!(outcome.repaint);

        // (3) Diagonal (−1, −1): cada eje a SU contenedor en UN solo evento.
        tree.set_scroll_offset(outer, [0.0, 0.0]);
        tree.set_scroll_offset(inner, [0.0, 0.0]);
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(-1.0, -1.0));
        assert_eq!(tree.scroll_offset(outer), [48.0, 0.0], "eje X → outer");
        assert_eq!(tree.scroll_offset(inner), [0.0, 48.0], "eje Y → inner");
        assert!(outcome.repaint && !outcome.cursor_changed);
    }

    /// Un eje SIN overflow en ningún contenedor de la cadena se DESCARTA sin
    /// afectar al otro: sobre el scrollable vertical (sin overflow X), la
    /// componente X de `LineDelta(3, 1)` no mueve nada y la Y scrollea.
    #[test]
    fn wheel_axis_without_overflow_is_dropped() {
        let (mut tree, _root, list, _items) = scroll_list();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(100.0, 50.0)); // sobre items[0]
        // Recorrido visible en Y (el scroll_max X del contenedor es 0).
        tree.set_scroll_offset(list, [0.0, 100.0]);

        // dx = 144 sin contenedor con overflow X → descartado (offset_x
        // queda 0); dy = 48 scrollea la lista con normalidad.
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(3.0, 1.0));
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 52.0],
            "X descartado (sin overflow), Y aplicado (100 − 48)"
        );
        assert!(outcome.repaint && !outcome.cursor_changed);

        // Caso espejo sobre el scrollable solo-X: diagonal (1, 1) con ambos
        // ejes sin recorrido visible → X clampa a 0 en el tope, Y se
        // descarta → nada cambia, sin repaint.
        let (mut tree, _root, row, _items) = scroll_row();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 100.0));
        let outcome = feed(&mut input, &mut tree, &wheel_lines_xy(1.0, 1.0));
        assert_eq!(
            tree.scroll_offset(row),
            [0.0, 0.0],
            "ambos ejes sin efecto: X clampeado, Y descartado"
        );
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "sin nada aplicable → sin repaint"
        );
    }

    // ------------------------------------------------------------------
    // M-01.6 (contrato B0): limpieza PEREZOSA de pressed/hover. Un widget
    // DETACHED (set_children keep-alive, no removido) conserva el estado
    // pressed del InputState: el descolgue no recorre el estado de input,
    // solo los guards `tree.contains` de eventos posteriores filtran — y
    // como el detached sigue vivo (contains == true), ni siquiera lo
    // filtran. La limpieza ocurre al soltar/cancelar el gesto, no antes.
    // ------------------------------------------------------------------
    #[test]
    fn detached_widget_keeps_pressed_state() {
        let (mut tree, root, card) = drag_card();
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(input.pressed, Some(card), "press sobre la tarjeta");
        assert_eq!(input.hover(), Some(card), "hover enter por el movimiento");

        // Detach con keep-alive (set_children, NO remove): el widget queda
        // vivo (contains == true), fuera del árbol activo.
        tree.set_children(root, &[]);
        assert!(tree.contains(card), "keep-alive: el detached sigue vivo");

        // Contrato: el estado pressed (y el hover) NO se limpia al detach.
        // La limpieza es perezosa (release/cancel del gesto), nunca en el
        // descolgue.
        assert_eq!(
            input.pressed,
            Some(card),
            "detach no limpia pressed: limpieza perezosa (input.rs contrato M-01.6)"
        );
        assert_eq!(
            input.hover(),
            Some(card),
            "detach no limpia hover: idem pereza"
        );

        // El gesto sigue vivo sobre el detached: un release normal lo cierra
        // en limpio (sin panic), como sobre cualquier widget vivo.
        feed(&mut input, &mut tree, &release());
        assert_eq!(input.pressed, None, "el release sí limpia pressed");
    }

    // ==================================================================
    // M-06: navegación de foco con Tab y click-to-focus ELEGIBLE.
    // ==================================================================

    /// Fila de 3 widgets enfocables (a 0..100, b 100..200, c 200..300) con la
    /// RAÍZ NO enfocable: el orden DFS de la navegación es a → b → c y la
    /// raíz no participa (tests de foco deterministas). `b` pinta
    /// `Paint::Solid` (visible y hittable, como un nodo real).
    fn focus_row() -> (WidgetTree, [WidgetId; 3]) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let ids = [0, 1, 2].map(|i| {
            let id = tree.create_widget(
                Some(root),
                Style {
                    size: taffy::Size {
                        width: length(100.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                if i == 1 {
                    Paint::Solid { color: [0.5; 4] }
                } else {
                    Paint::None
                },
            );
            tree.set_focusable(id, true);
            id
        });
        assert!(tree.compute_layout(root, vp()));
        (tree, ids)
    }

    /// `KeyInfo` de Tab con/sin Shift (los tests no fabrican `KeyEvent`s de
    /// winit: ejercitan el ruteo real de [`crate::keyboard::route_key`]).
    fn tab_info(shift: bool) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Tab,
            text: Some('\t'),
            modifiers: KeyModifiers {
                shift,
                ..KeyModifiers::default()
            },
        }
    }

    /// Tab mueve el foco al SIGUIENTE enfocable en orden DFS.
    #[test]
    fn tab_moves_focus_forward() {
        let (mut tree, ids) = focus_row();
        tree.set_focus(Some(ids[0]));

        assert!(
            crate::keyboard::route_key(&mut tree, &tab_info(false)),
            "Tab navegó: la app debe repintar"
        );
        assert_eq!(
            tree.focused(),
            Some(ids[1]),
            "el foco avanza al siguiente enfocable"
        );
    }

    /// Shift+Tab mueve el foco al enfocable ANTERIOR.
    #[test]
    fn shift_tab_moves_backward() {
        let (mut tree, ids) = focus_row();
        tree.set_focus(Some(ids[1]));

        assert!(crate::keyboard::route_key(&mut tree, &tab_info(true)));
        assert_eq!(
            tree.focused(),
            Some(ids[0]),
            "Shift+Tab retrocede al enfocable anterior"
        );
    }

    /// En los extremos la navegación ENVUELVE: último → primero con Tab y
    /// primero → último con Shift+Tab.
    #[test]
    fn tab_wraps_at_ends() {
        let (mut tree, ids) = focus_row();

        tree.set_focus(Some(ids[2]));
        assert!(crate::keyboard::route_key(&mut tree, &tab_info(false)));
        assert_eq!(
            tree.focused(),
            Some(ids[0]),
            "Tab en el último envuelve al primero"
        );

        assert!(crate::keyboard::route_key(&mut tree, &tab_info(true)));
        assert_eq!(
            tree.focused(),
            Some(ids[2]),
            "Shift+Tab en el primero envuelve al último"
        );
    }

    /// Focus trap (base de los diálogos modales): el widget enfocado recibe
    /// Tab PRIMERO; si lo CONSUME, la navegación global no corre.
    #[test]
    fn tab_consumed_by_widget_is_not_routed() {
        let (mut tree, ids) = focus_row();
        tree.set_focus(Some(ids[0]));
        let consumed = Rc::new(Cell::new(0u32));
        let consumed_in = consumed.clone();
        tree.set_on_key(
            ids[0],
            Box::new(move |_tree, info| {
                if info.key == EngineKey::Tab {
                    consumed_in.set(consumed_in.get() + 1);
                    true
                } else {
                    false
                }
            }),
        );

        assert!(
            crate::keyboard::route_key(&mut tree, &tab_info(false)),
            "el widget consumió la tecla"
        );
        assert_eq!(
            tree.focused(),
            Some(ids[0]),
            "consumida: el foco NO se mueve (focus trap)"
        );
        assert_eq!(
            consumed.get(),
            1,
            "el widget la recibió exactamente una vez"
        );
    }

    /// Sin foco, Tab enfoca el primer enfocable (y Shift+Tab el último):
    /// arranque de la navegación desde el vacío.
    #[test]
    fn tab_without_focus_focuses_first() {
        let (mut tree, ids) = focus_row();
        assert_eq!(tree.focused(), None, "precondición: sin foco");

        assert!(crate::keyboard::route_key(&mut tree, &tab_info(false)));
        assert_eq!(
            tree.focused(),
            Some(ids[0]),
            "Tab sin foco enfoca el primero"
        );

        tree.set_focus(None);
        assert!(crate::keyboard::route_key(&mut tree, &tab_info(true)));
        assert_eq!(
            tree.focused(),
            Some(ids[2]),
            "Shift+Tab sin foco enfoca el último"
        );
    }

    /// Click sobre un widget NO enfocable (visible, con paint) sin ancestro
    /// enfocable: con M-06 ratón el fondo inerte LIMPIA el foco actual (misma
    /// regla que el tap táctil). La raíz también es no enfocable en este
    /// fixture. El press sigue siendo el hit CRUDO para dispatch.
    #[test]
    fn click_does_not_focus_unfocusable() {
        let (mut tree, ids) = focus_row();
        tree.set_focusable(ids[1], false);
        tree.set_focus(Some(ids[0]));
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(150.0, 50.0));
        assert_eq!(
            hit_test(&tree, VIEWPORT, [150.0, 50.0]),
            Some(ids[1]),
            "el widget no enfocable sigue siendo objetivo del hit-test"
        );
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            None,
            "sin ancestro enfocable y fondo inerte, el foco se limpia"
        );
        feed(&mut input, &mut tree, &release());
    }

    /// Elegibilidad ≠ interactividad: el click se despacha al widget NO
    /// enfocable con normalidad, aunque no reciba el foco.
    #[test]
    fn click_still_dispatches_to_unfocusable() {
        let (mut tree, ids) = focus_row();
        tree.set_focusable(ids[1], false);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            ids[1],
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        tree.set_focus(Some(ids[0]));
        let mut input = InputState::new();

        feed(&mut input, &mut tree, &cursor_moved(150.0, 50.0));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &release());

        assert_eq!(
            clicks.get(),
            1,
            "el on_click del no enfocable SÍ corre (elegibilidad ≠ interactividad)"
        );
        assert_eq!(tree.focused(), Some(ids[0]), "y el foco sigue donde estaba");
    }

    /// Press de ratón sobre fondo INERTE con un `TextField` enfocado: M-06
    /// ratón limpia el foco y dispara el blur (misma regla que el tap táctil).
    #[test]
    fn mouse_blur_press_on_inert_background_clears_focused_text_field() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        for id in tree.children(field.widget()).to_vec() {
            tree.set_focusable(id, false);
        }
        assert!(tree.compute_layout(root, vp()));

        let blurs = Rc::new(Cell::new(0u32));
        let blur_in = blurs.clone();
        tree.set_on_blur(
            field.widget(),
            Box::new(move |_tree, _id| blur_in.set(blur_in.get() + 1)),
        );
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.focused(), Some(field.widget()));

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(300.0, 250.0));
        assert_eq!(
            hit_test(&tree, VIEWPORT, [300.0, 250.0]),
            Some(root),
            "el press cae en la zona inerte de la raíz"
        );
        let outcome = feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), None, "el fondo inerte limpia el foco");
        assert_eq!(blurs.get(), 1, "el blur del TextField corre UNA vez");
        assert!(outcome.repaint, "el blur puede cambiar el frame");
        feed(&mut input, &mut tree, &release());
    }

    /// Press sobre un nodo CLICABLE no enfocable: no es fondo, conserva el
    /// foco actual y el click sigue despachándose al soltar.
    #[test]
    fn mouse_blur_press_on_clickable_unfocusable_keeps_focus() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let editor = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let button = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(editor, true);
        tree.set_focusable(button, false);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        tree.set_focus(Some(editor));
        assert!(tree.compute_layout(root, vp()));

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(200.0, 50.0));
        assert_eq!(hit_test(&tree, VIEWPORT, [200.0, 50.0]), Some(button));
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(editor),
            "un control clicable no enfocable NO roba el foco"
        );
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 1, "el click del control corre");
        assert_eq!(tree.focused(), Some(editor), "y el foco sigue igual");
    }

    /// Press sobre el thumb de la scrollbar (arrastrable): no es fondo y
    /// conserva el foco del editor.
    #[test]
    fn mouse_blur_press_on_scrollbar_thumb_keeps_focus() {
        let (mut tree, root, scroller, inside, _outside) = text_fields_inside_outer_scroller();
        let bar = crate::scrollbar::ScrollBar::attach(
            &mut tree,
            root,
            scroller,
            crate::scrollbar::Orientation::Vertical,
            crate::scrollbar::ScrollBarOpts::default(),
        );
        let (track, thumb) = bar.widgets();
        tree.set_focusable(track, false);
        tree.set_focusable(thumb, false);
        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(tree.style(thumb).display, Display::Flex);
        let origin =
            crate::text_editor_common::absolute_origin(&tree, thumb).expect("thumb layoutado");
        let size = tree.layout(thumb).expect("thumb layoutado").size;
        let point = [origin[0] + size.width / 2.0, origin[1] + size.height / 2.0];
        assert_eq!(hit_test(&tree, VIEWPORT, point), Some(thumb));
        tree.set_focus(Some(inside.widget()));

        let mut input = InputState::new();
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(f64::from(point[0]), f64::from(point[1])),
        );
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(inside.widget()),
            "el thumb arrastrable conserva el foco del editor"
        );
        feed(&mut input, &mut tree, &release());

        let track_origin =
            crate::text_editor_common::absolute_origin(&tree, track).expect("track layoutado");
        let track_size = tree.layout(track).expect("track layoutado").size;
        let track_point = [
            track_origin[0] + track_size.width / 2.0,
            (track_origin[1] + size.height + 1.0).min(track_origin[1] + track_size.height),
        ];
        assert_eq!(hit_test(&tree, VIEWPORT, track_point), Some(track));
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(f64::from(track_point[0]), f64::from(track_point[1])),
        );
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(inside.widget()),
            "el track de la scrollbar tampoco limpia el foco"
        );
        feed(&mut input, &mut tree, &release());
    }

    /// Press DENTRO del TextField enfocado (decoraciones no enfocables): el
    /// ancestro enfocable resuelve al propio campo y el foco se conserva.
    #[test]
    fn mouse_blur_press_inside_focused_text_field_keeps_focus() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        for id in tree.children(field.widget()).to_vec() {
            tree.set_focusable(id, false);
        }
        assert!(tree.compute_layout(root, vp()));
        tree.set_focus(Some(field.widget()));

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(50.0, 18.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "pulsar dentro del campo conserva su foco"
        );
        feed(&mut input, &mut tree, &release());
    }

    /// Gesto de arrastre que empieza en fondo inerte: el blur ocurre UNA vez
    /// al presionar y los movimientos/release posteriores no lo repiten.
    #[test]
    fn mouse_blur_drag_starting_on_inert_background_blurs_once() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let editor = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let inert = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(editor, true);
        tree.set_focusable(inert, false);
        assert!(tree.compute_layout(root, vp()));

        let blurs = Rc::new(Cell::new(0u32));
        let blur_in = blurs.clone();
        tree.set_on_blur(
            editor,
            Box::new(move |_tree, _id| blur_in.set(blur_in.get() + 1)),
        );
        tree.set_focus(Some(editor));

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(300.0, 50.0));
        assert_eq!(hit_test(&tree, VIEWPORT, [300.0, 50.0]), Some(inert));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.focused(), None, "el press de fondo limpia el foco");
        assert_eq!(blurs.get(), 1, "el blur corre al presionar");
        feed(&mut input, &mut tree, &cursor_moved(200.0, 100.0));
        feed(&mut input, &mut tree, &cursor_moved(150.0, 120.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(blurs.get(), 1, "el arrastre posterior no repite el blur");
    }

    /// z-index alto dentro de un scroller: el hit inverso respeta el orden de
    /// pintado, pero sigue clipeado al content box del scroller (un punto
    /// fuera del clip NO pega al hijo aunque su z sea máximo).
    #[test]
    fn high_z_child_inside_scroller_respects_paint_order_and_clip() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        let high = tree.create_widget(
            Some(scroller),
            Style {
                position: taffy::Position::Absolute,
                inset: taffy::Rect {
                    left: length(0.0),
                    right: auto(),
                    top: length(50.0),
                    bottom: auto(),
                },
                size: taffy::Size {
                    width: length(50.0),
                    height: length(200.0),
                },
                ..Style::default()
            },
            Paint::Solid {
                color: [1.0, 0.0, 0.0, 1.0],
            },
        );
        tree.set_z_index(high, i32::MAX);
        assert!(tree.compute_layout(root, vp()));

        // Dentro del clip del scroller (y=75 < 100): el hijo z alto es el
        // topmost y gana al propio scroller.
        assert_eq!(
            hit_test(&tree, VIEWPORT, [10.0, 75.0]),
            Some(high),
            "el orden de pintado por z se aplica también al hit inverso"
        );
        // y=120 está dentro de la CAJA del hijo pero FUERA del content box
        // scrolleable (clip): el z máximo no puede escapar del clip; el hit
        // cae en la raíz.
        assert_eq!(
            hit_test(&tree, VIEWPORT, [10.0, 120.0]),
            Some(root),
            "un z alto fuera del clip del scroller NO es objetivo"
        );
    }

    // ==================================================================
    // S0 — LONG PRESS + DRAG TÁCTIL OPT-IN. Reloj INYECTADO (`Instant`
    // explícito, sin sleeps). El long press solo existe si un ancestro del
    // hit tiene `on_long_press`; el drag táctil solo si tiene
    // `on_touch_drag`. Ninguno cambia el foco por sí mismo.
    // ==================================================================

    /// Alimenta un evento con `now` explícito (variante determinista).
    fn feed_at(
        input: &mut InputState,
        tree: &mut WidgetTree,
        event: &WindowEvent,
        now: std::time::Instant,
    ) -> InputOutcome {
        input.handle_window_event_at(tree, VIEWPORT, event, 1.0, now)
    }

    /// Root column no enfocable, `other` (foco previo) y un scroller 220×100
    /// con un item 220×300 (overflow Y real). El punto (50, 50) pega al
    /// ITEM (y=30+20 dentro del scroller); el long press/drag se resuelve al
    /// scroller si sus handlers viven ahí.
    fn long_press_fixture() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(root, false);
        let other = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(120.0),
                    height: length(30.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(other, true);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(220.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        let item = tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(220.0),
                    height: length(300.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(tree.compute_layout(root, vp()));
        assert!(tree.scroll_max(scroller)[1] > 0.0, "fixture: overflow Y");
        (tree, scroller, item, other)
    }

    /// Long press de prueba sobre `id`: acumula la `LongPressInfo` EXACTA.
    fn record_long_press(
        tree: &mut WidgetTree,
        id: WidgetId,
        log: &Rc<RefCell<Vec<LongPressInfo>>>,
    ) {
        let log = log.clone();
        tree.set_on_long_press(
            id,
            Box::new(move |_tree, info| log.borrow_mut().push(*info)),
        );
    }

    // ------------------------------------------------------------------
    // S0.1 Deadline determinista: 499 ms no dispara, 500 ms dispara Started
    //      UNA vez y un poll posterior no repite. Después, Moved/Ended del
    //      gesto no hacen pan ni click ni cambian el foco.
    // ------------------------------------------------------------------
    #[test]
    fn long_press_fires_once_at_deadline_and_consumes_rest_without_pan_or_click() {
        let (mut tree, scroller, item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        assert_eq!(input.next_touch_long_press_deadline(), None);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 70, 50.0, 50.0),
            start,
        );
        assert_eq!(
            input.next_touch_long_press_deadline(),
            Some(start + std::time::Duration::from_millis(500)),
            "el deadline se arma a Started + 500 ms"
        );
        assert_eq!(
            feed_at(
                &mut input,
                &mut tree,
                &touch(TouchPhase::Moved, 70, 50.0, 50.0),
                start + std::time::Duration::from_millis(499),
            ),
            InputOutcome::NOTHING,
            "antes del deadline no hay long press (el Moved quieto no cambia nada)"
        );
        assert!(log.borrow().is_empty());

        let fired =
            input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(fired.repaint, "Started del long press repinta");
        assert_eq!(log.borrow().len(), 1, "Started exactamente UNA vez");
        assert_eq!(log.borrow()[0].phase, LongPressPhase::Started);
        assert_eq!(log.borrow()[0].position, [50.0, 50.0]);
        assert_eq!(log.borrow()[0].target, item);
        assert_eq!(
            input.next_touch_long_press_deadline(),
            None,
            "ya activado: no queda deadline pendiente"
        );

        assert_eq!(
            input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(900)),
            InputOutcome::NOTHING,
            "el deadline no se re-dispara"
        );
        assert_eq!(log.borrow().len(), 1);

        // Mover DESPUÉS de activar: Moved del long press, SIN pan.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 70, 50.0, 10.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[1].phase, LongPressPhase::Moved);
        assert_eq!(log.borrow()[1].position, [50.0, 10.0]);
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 0.0],
            "un long press activo NO hace pan"
        );

        let ended = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 70, 50.0, 10.0),
            start + std::time::Duration::from_millis(700),
        );
        assert!(ended.repaint);
        assert_eq!(log.borrow().len(), 3);
        assert_eq!(log.borrow()[2].phase, LongPressPhase::Ended);
        assert_eq!(log.borrow()[2].position, [50.0, 10.0]);
        assert_eq!(clicks.get(), 0, "post-activación NO hay click");
        assert_eq!(
            tree.focused(),
            Some(other),
            "la infraestructura long press no cambia el foco"
        );
        assert_eq!(input.active_touch(), None);
    }

    // ------------------------------------------------------------------
    // S0.2 Movimiento > slop ANTES del deadline: el long press se cancela en
    //      silencio y el pan de scroll sigue EXACTAMENTE como antes.
    // ------------------------------------------------------------------
    #[test]
    fn long_press_cancelled_by_move_before_deadline_and_pan_still_works() {
        let (mut tree, scroller, item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 71, 50.0, 50.0),
            start,
        );
        // dy = 20 − 50 = −30 (> slop 8): cancela el pendiente y panea +30.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 71, 50.0, 20.0),
            start + std::time::Duration::from_millis(120),
        );
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 30.0],
            "el pan existente se aplica igual"
        );
        assert_eq!(
            input.next_touch_long_press_deadline(),
            None,
            "el movimiento canceló el deadline"
        );
        assert_eq!(
            input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500)),
            InputOutcome::NOTHING
        );
        assert!(log.borrow().is_empty(), "nunca empezó: sin fases");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 71, 50.0, 20.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(clicks.get(), 0, "un pan no es click");
        assert_eq!(tree.focused(), Some(other), "el pan no roba el foco");
    }

    // ------------------------------------------------------------------
    // S0.2b SLOP-FIRST: Moved o Ended a > slop justo en/después del deadline
    //       NO disparan long press (aunque el poll llegue tarde). El pan de
    //       un Moved legítimo sigue; el Ended lejano sin Moved tampoco click.
    // ------------------------------------------------------------------
    #[test]
    fn far_move_or_end_at_deadline_never_activates_long_press() {
        let (mut tree, scroller, item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 83, 50.0, 50.0),
            start,
        );
        // A exactamente 500 ms pero con 40 px de recorrido: se cancela ANTES
        // del poll; el pan existente aplica +40.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 83, 50.0, 10.0),
            start + std::time::Duration::from_millis(500),
        );
        assert!(log.borrow().is_empty(), "no hay Started a 40 px");
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 40.0],
            "el Moved legítimo sigue paneando"
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 83, 50.0, 10.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(clicks.get(), 0, "el gesto no degrada a click");

        // Nuevo gesto: Ended a 40 px sin Moved intermedio, en el deadline.
        let start = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 84, 50.0, 50.0),
            start,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 84, 90.0, 50.0),
            start + std::time::Duration::from_millis(500),
        );
        assert!(log.borrow().is_empty(), "Ended lejano no resucita el timer");
        assert_eq!(clicks.get(), 0, "Ended lejano sin Moved no clickea");
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 40.0],
            "el Ended no panea"
        );
        assert_eq!(input.active_touch(), None);
    }

    // ------------------------------------------------------------------
    // S0.3 Un TAP antes del deadline conserva la semántica existente:
    //      Ended dispara click y aplica el foco del tap actual.
    // ------------------------------------------------------------------
    #[test]
    fn tap_before_long_press_deadline_keeps_click_and_focus() {
        let (mut tree, scroller, item, _other) = long_press_fixture();
        tree.set_focusable(item, true);
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 72, 50.0, 50.0),
            start,
        );
        assert_eq!(tree.focused(), None, "Started no enfoca");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 72, 50.0, 50.0),
            start + std::time::Duration::from_millis(150),
        );
        assert_eq!(clicks.get(), 1, "tap normal: click existente");
        assert_eq!(tree.focused(), Some(item), "el tap actual enfoca el item");
        assert!(log.borrow().is_empty(), "el tap nunca dispara long press");
        assert_eq!(input.next_touch_long_press_deadline(), None);
    }

    // ------------------------------------------------------------------
    // S0.3b `on_long_press` NO convierte un área inerte en interactiva para
    //       el TAP: el blur de fondo se conserva. El long press se activa por
    //       su timer SIN enfocar automáticamente.
    // ------------------------------------------------------------------
    #[test]
    fn tap_on_inert_long_press_area_still_blurs_and_press_activates_without_focus() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(root, false);
        let other = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(120.0),
                    height: length(30.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let wide = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(300.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(wide, false);
        let inert = tree.create_widget(
            Some(wide),
            Style {
                size: taffy::Size {
                    width: percent(1.0),
                    height: percent(1.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(inert, false);
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, wide, &log);
        assert!(tree.compute_layout(root, vp()));
        tree.set_focus(Some(other));

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        // Tap de fondo sobre el hijo inerte (sin foco/clic/drag): limpia foco.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 87, 50.0, 80.0),
            start,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 87, 50.0, 80.0),
            start + std::time::Duration::from_millis(100),
        );
        assert_eq!(
            tree.focused(),
            None,
            "on_long_press no bloquea el blur de un tap de fondo"
        );
        assert!(log.borrow().is_empty(), "el tap no es long press");

        // El long press sigue activándose por su timer, sin enfocar.
        let start = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 88, 50.0, 80.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert_eq!(log.borrow().len(), 1);
        assert_eq!(log.borrow()[0].phase, LongPressPhase::Started);
        assert_eq!(log.borrow()[0].target, inert);
        assert_eq!(
            tree.focused(),
            None,
            "la infraestructura long press no enfoca automáticamente"
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 88, 50.0, 80.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(tree.focused(), None);
    }

    // ------------------------------------------------------------------
    // S0.4 Cancelación: TouchCancelled, foco de ventana/suspensión y un
    //      segundo dedo despachan Cancelled (si empezó) sin click ni foco.
    // ------------------------------------------------------------------
    #[test]
    fn long_press_cancellation_paths_dispatch_cancelled_once() {
        let (mut tree, scroller, _item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 73, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert_eq!(log.borrow()[0].phase, LongPressPhase::Started);

        // TouchCancelled del sistema.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 73, 50.0, 50.0),
            start + std::time::Duration::from_millis(550),
        );
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[1].phase, LongPressPhase::Cancelled);
        assert_eq!(input.active_touch(), None);
        assert_eq!(tree.focused(), Some(other), "cancel no toca el foco");

        // Foco de ventana / Suspended (misma API de la app).
        let start = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 74, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        let cancelled = input.cancel_touch_gestures(&mut tree);
        assert!(cancelled.repaint);
        assert_eq!(log.borrow().len(), 4);
        assert_eq!(log.borrow()[3].phase, LongPressPhase::Cancelled);
        assert_eq!(input.active_touch(), None);
        assert_eq!(tree.focused(), Some(other));
        assert_eq!(
            input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_secs(1)),
            InputOutcome::NOTHING
        );
    }

    #[test]
    fn second_finger_cancels_pending_long_press_without_transfer() {
        let (mut tree, scroller, item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 75, 50.0, 50.0),
            start,
        );
        // Segundo dedo ANTES del deadline: CANCELA POR COMPLETO el gesto del
        // primero (no solo el timer): deja de estar activo para que sus
        // Moved/Ended no puedan panearear ni clickear.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 76, 100.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert_eq!(
            input.active_touch(),
            None,
            "el segundo dedo cierra el gesto del primero"
        );
        assert_eq!(
            input.next_touch_long_press_deadline(),
            None,
            "el segundo dedo canceló el deadline"
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(log.borrow().is_empty());
        // El primer dedo sigue moviéndose: sin pan (offset intacto) y sin
        // transferencia al segundo.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 75, 50.0, 10.0),
            start + std::time::Duration::from_millis(550),
        );
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 0.0],
            "un primer dedo cancelado no panea"
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 75, 50.0, 50.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(clicks.get(), 0, "sin transferencia inadvertida a tap");
    }

    // ------------------------------------------------------------------
    // S0.4b Cancelación con target CRUDO muerto y ancestro vivo: no se
    //       despacha `Cancelled` con un id obsoleto (ni long press ni drag).
    // ------------------------------------------------------------------
    #[test]
    fn cancel_with_dead_raw_target_and_live_ancestor_skips_stale_dispatch() {
        // Long press.
        let (mut tree, scroller, item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 85, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert_eq!(log.borrow().len(), 1);
        tree.remove(item);
        assert!(tree.contains(scroller), "el ancestro sigue vivo");
        // No debe despachar Cancelled con `target` muerto ni paniquear.
        let _ = input.cancel_touch_gestures(&mut tree);
        assert_eq!(
            log.borrow().len(),
            1,
            "sin Cancelled stale cuando el target crudo murió"
        );

        // Drag táctil.
        let (mut tree, scroller, item, _other) = long_press_fixture();
        let drag_log = Rc::new(RefCell::new(Vec::<DragPhase>::new()));
        let drag_log_in = drag_log.clone();
        tree.set_on_touch_drag(
            scroller,
            Box::new(move |_tree, info| drag_log_in.borrow_mut().push(info.phase)),
        );
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 86, 50.0, 50.0),
            start,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 86, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert_eq!(drag_log.borrow().len(), 1, "Started del drag táctil");
        tree.remove(item);
        assert!(tree.contains(scroller), "el handle sigue vivo");
        let _ = input.cancel_touch_gestures(&mut tree);
        assert_eq!(
            drag_log.borrow().len(),
            1,
            "sin Cancelled stale cuando el target crudo murió"
        );
    }

    // ------------------------------------------------------------------
    // S0.5 Un handler que REMUEVE su target en Started: no hay pánico por id
    //      obsoleto y el gesto no vuelve a invocarse.
    // ------------------------------------------------------------------
    #[test]
    fn long_press_handler_removing_target_cleans_up_without_stale_dispatch() {
        let (mut tree, scroller, item, _other) = long_press_fixture();
        let calls = Rc::new(Cell::new(0u32));
        let calls_in = calls.clone();
        tree.set_on_long_press(
            scroller,
            Box::new(move |tree, _info| {
                calls_in.set(calls_in.get() + 1);
                if tree.contains(item) {
                    tree.remove(item);
                }
            }),
        );
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 77, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(!tree.contains(item));
        assert_eq!(calls.get(), 1);
        assert_eq!(
            input.next_touch_long_press_deadline(),
            None,
            "target muerto: el gesto se descarta"
        );
        // Moved/Ended no tocan ids muertos ni repiten el handler.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 77, 50.0, 50.0),
            start + std::time::Duration::from_millis(600),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 77, 50.0, 50.0),
            start + std::time::Duration::from_millis(700),
        );
        assert_eq!(
            calls.get(),
            1,
            "Started no se repite tras remover el target"
        );
    }

    // ------------------------------------------------------------------
    // S0.6 Drag táctil opt-in: captura el handle/ancestro, emite
    //      Started/Moved/Ended con DragInfo, suprime pan/click/long press y
    //      no cambia el foco. El ratón sigue usando SOLO `on_drag`.
    // ------------------------------------------------------------------
    #[test]
    fn touch_drag_opt_in_captures_and_keeps_mouse_drag_separate() {
        let (mut tree, scroller, item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let touch_log = Rc::new(RefCell::new(Vec::<DragPhase>::new()));
        let touch_log_in = touch_log.clone();
        tree.set_on_touch_drag(
            scroller,
            Box::new(move |_tree, info| touch_log_in.borrow_mut().push(info.phase)),
        );
        let mouse_log = Rc::new(RefCell::new(Vec::<DragPhase>::new()));
        let mouse_log_in = mouse_log.clone();
        tree.set_on_drag(
            scroller,
            Box::new(move |_tree, info| mouse_log_in.borrow_mut().push(info.phase)),
        );
        let long_log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &long_log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );

        // Ratón: solo la ranura on_drag (semántica de drag intacta).
        let mut mouse = InputState::new();
        feed(&mut mouse, &mut tree, &cursor_moved(50.0, 50.0));
        feed(&mut mouse, &mut tree, &press());
        feed(&mut mouse, &mut tree, &cursor_moved(56.0, 50.0));
        feed(&mut mouse, &mut tree, &release());
        assert_eq!(
            *mouse_log.borrow(),
            vec![DragPhase::Started, DragPhase::Ended],
            "el ratón despacha on_drag (no el táctil)"
        );
        assert!(touch_log.borrow().is_empty());
        // El press de ratón enfocó el item (click-to-focus existente): se
        // restaura el foco del fixture ANTES del gesto táctil para que el
        // assert final mida que el drag táctil no lo cambia.
        tree.set_focus(Some(other));

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 78, 50.0, 50.0),
            start,
        );
        // 2 px < slop 4: captura instalada, todavía sin Started; ya suprime
        // pan/long press/click.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 78, 52.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert!(touch_log.borrow().is_empty());
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 0.0],
            "la captura táctil suprime el pan"
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(
            long_log.borrow().is_empty(),
            "la captura táctil suprime long press"
        );

        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 78, 60.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 78, 70.0, 50.0),
            start + std::time::Duration::from_millis(120),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 78, 70.0, 50.0),
            start + std::time::Duration::from_millis(150),
        );
        assert_eq!(
            *touch_log.borrow(),
            vec![DragPhase::Started, DragPhase::Moved, DragPhase::Ended],
            "drag táctil completo en orden"
        );
        assert_eq!(
            mouse_log.borrow().len(),
            2,
            "el mouse no ve el gesto táctil"
        );
        assert_eq!(clicks.get(), 0, "el drag táctil suprime click");
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 0.0],
            "ningún Moved del drag táctil panea"
        );
        assert_eq!(
            tree.focused(),
            Some(other),
            "el drag táctil no cambia el foco"
        );
    }

    #[test]
    fn ended_at_deadline_without_prior_poll_activates_then_ends_without_click() {
        let (mut tree, scroller, item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 82, 50.0, 50.0),
            start,
        );
        // El dedo se levanta justo en el deadline ANTES de que el loop haya
        // sondeado: el camino de evento activa Started y cierra con Ended.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 82, 50.0, 50.0),
            start + std::time::Duration::from_millis(500),
        );
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[0].phase, LongPressPhase::Started);
        assert_eq!(log.borrow()[1].phase, LongPressPhase::Ended);
        assert_eq!(clicks.get(), 0, "no degrada a tap");
        assert_eq!(tree.focused(), Some(other), "no cambia el foco");
    }

    #[test]
    fn touch_drag_cancels_on_system_cancel_and_window_loss() {
        let (mut tree, scroller, item, other) = long_press_fixture();
        tree.set_focus(Some(other));
        let log = Rc::new(RefCell::new(Vec::<DragPhase>::new()));
        let log_in = log.clone();
        tree.set_on_touch_drag(
            scroller,
            Box::new(move |_tree, info| log_in.borrow_mut().push(info.phase)),
        );
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            item,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );

        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 80, 50.0, 50.0),
            start,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 80, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 80, 60.0, 50.0),
            start + std::time::Duration::from_millis(60),
        );
        assert_eq!(
            *log.borrow(),
            vec![DragPhase::Started, DragPhase::Cancelled]
        );
        assert_eq!(input.active_touch(), None);
        assert_eq!(tree.focused(), Some(other));
        assert_eq!(clicks.get(), 0);

        // Segunda captura + pérdida de foco de ventana/suspensión.
        let start = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 81, 50.0, 50.0),
            start,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 81, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        let cancelled = input.cancel_touch_gestures(&mut tree);
        assert!(cancelled.repaint);
        assert_eq!(log.borrow().len(), 4);
        assert_eq!(log.borrow()[3], DragPhase::Cancelled);
        assert_eq!(clicks.get(), 0);
        assert_eq!(tree.focused(), Some(other), "cancel no toca el foco");
    }

    // ------------------------------------------------------------------
    // S0.7 Señal interna `touch_drag_target`: expone el widget capturado
    //      desde el DOWN (aunque el dedo nunca supere el slop) y la pierde
    //      en todos los cierres; el segundo dedo la cancela sin heredarla.
    // ------------------------------------------------------------------
    #[test]
    fn touch_drag_target_reports_capture_from_down_until_ended_or_cancelled() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        tree.set_on_touch_drag(scroller, Box::new(|_tree, _info| {}));
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        assert_eq!(input.touch_drag_target(), None, "estado nuevo: sin captura");

        // DOWN sobre la cadena del handler: la captura existe YA, antes de
        // superar el slop (un tap corto sobre un handle también cuenta).
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 91, 50.0, 50.0),
            start,
        );
        assert_eq!(
            input.touch_drag_target(),
            Some(scroller),
            "el objetivo RESUELTO es el ancestro con on_touch_drag"
        );
        // Un Moved dentro del slop no la pierde ni la cambia.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 91, 52.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert_eq!(input.touch_drag_target(), Some(scroller));
        // Ended la limpia.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 91, 52.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert_eq!(input.touch_drag_target(), None, "Ended cierra la captura");

        // Nuevo gesto + Cancelled del sistema: también `None`.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 91, 50.0, 50.0),
            start + std::time::Duration::from_millis(200),
        );
        assert_eq!(input.touch_drag_target(), Some(scroller));
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 91, 50.0, 50.0),
            start + std::time::Duration::from_millis(250),
        );
        assert_eq!(
            input.touch_drag_target(),
            None,
            "Cancelled cierra la captura"
        );
    }

    #[test]
    fn second_finger_cancels_touch_drag_capture_without_replacing_target() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        tree.set_on_touch_drag(scroller, Box::new(|_tree, _info| {}));
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 92, 50.0, 50.0),
            start,
        );
        assert_eq!(input.touch_drag_target(), Some(scroller));

        // v1 single-touch: el dedo ajeno CANCELA por completo la captura del
        // primero; jamás la hereda ni la reemplaza por su propio objetivo.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 93, 100.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert_eq!(
            input.touch_drag_target(),
            None,
            "el segundo dedo no reemplaza la captura activa"
        );
        // El primer dedo ya no puede reinstalarla: sus eventos se ignoran.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 92, 60.0, 50.0),
            start + std::time::Duration::from_millis(60),
        );
        assert_eq!(input.touch_drag_target(), None);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 92, 60.0, 50.0),
            start + std::time::Duration::from_millis(70),
        );
        assert_eq!(input.touch_drag_target(), None);
    }

    // ==================================================================
    // S1 — SEÑAL DE CIERRE DE LA CAPTURA `on_touch_drag`.
    // `touch_capture_end` registra serial/widget/target/started/cancelled
    // ANTES de limpiar la captura y persiste hasta el siguiente
    // `Touch::Started` o `reset`. Un `Ended` sin slop no despacha fases,
    // pero sí deja señal y `repaint` para que la app bombee un frame.
    // ==================================================================

    /// Fixture de captura táctil: scroller con `on_touch_drag` que registra
    /// sus fases. (50, 50) pega al item y resuelve la captura al scroller.
    fn touch_capture_fixture() -> (WidgetTree, WidgetId, WidgetId, Rc<RefCell<Vec<DragPhase>>>) {
        let (mut tree, scroller, item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<DragPhase>::new()));
        let log_in = log.clone();
        tree.set_on_touch_drag(
            scroller,
            Box::new(move |_tree, info| log_in.borrow_mut().push(info.phase)),
        );
        (tree, scroller, item, log)
    }

    #[test]
    fn touch_capture_end_records_unstarted_ended_and_repaints_for_pump() {
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 140, 50.0, 50.0),
            start,
        );
        let serial = input
            .touch_drag_serial()
            .expect("el Started instala la captura");
        assert_ne!(serial, 0, "el serial asignado nunca es 0");
        assert_eq!(input.touch_capture_end(), None, "aún no hay cierre");
        // 2 px < slop de drag: la captura existe pero no despacha Started.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 140, 52.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert!(log.borrow().is_empty(), "sin slop no hay fases");
        let outcome = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 140, 52.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert!(
            outcome.repaint,
            "un Ended de captura sin slop repinta para que la app bombee"
        );
        assert!(
            log.borrow().is_empty(),
            "sin slop el Ended no invoca on_touch_drag"
        );
        assert_eq!(input.touch_drag_serial(), None);
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: false,
                cancelled: false,
            }),
            "cierre normal sin slop: started=false, cancelled=false"
        );
    }

    #[test]
    fn touch_capture_end_records_started_ended() {
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 141, 50.0, 50.0),
            start,
        );
        let serial = input.touch_drag_serial().expect("captura instalada");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 141, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert_eq!(*log.borrow(), vec![DragPhase::Started]);
        assert_eq!(
            input.touch_drag_serial(),
            Some(serial),
            "el serial es estable durante el gesto"
        );
        let outcome = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 141, 60.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert!(outcome.repaint);
        assert_eq!(
            *log.borrow(),
            vec![DragPhase::Started, DragPhase::Ended],
            "el drag táctil conserva sus fases"
        );
        assert_eq!(input.touch_drag_serial(), None);
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: true,
                cancelled: false,
            })
        );
    }

    #[test]
    fn touch_capture_end_records_system_cancelled() {
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 142, 50.0, 50.0),
            start,
        );
        let serial = input.touch_drag_serial().expect("captura instalada");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 142, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 142, 60.0, 50.0),
            start + std::time::Duration::from_millis(60),
        );
        assert_eq!(
            *log.borrow(),
            vec![DragPhase::Started, DragPhase::Cancelled]
        );
        assert_eq!(input.touch_drag_serial(), None);
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: true,
                cancelled: true,
            })
        );
    }

    #[test]
    fn touch_capture_end_records_second_finger_cancel() {
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 143, 50.0, 50.0),
            start,
        );
        let serial = input.touch_drag_serial().expect("captura instalada");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 143, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        // El segundo dedo cancela la captura del primero sin heredarla.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 144, 100.0, 50.0),
            start + std::time::Duration::from_millis(60),
        );
        assert_eq!(
            *log.borrow(),
            vec![DragPhase::Started, DragPhase::Cancelled]
        );
        assert_eq!(input.touch_drag_target(), None);
        assert_eq!(input.touch_drag_serial(), None);
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: true,
                cancelled: true,
            }),
            "el cierre conserva el serial y los ids del primer dedo"
        );
    }

    #[test]
    fn touch_capture_end_records_widget_removed_on_ended() {
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 145, 50.0, 50.0),
            start,
        );
        let serial = input.touch_drag_serial().expect("captura instalada");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 145, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert_eq!(*log.borrow(), vec![DragPhase::Started]);
        tree.remove(scroller);
        assert!(!tree.contains(scroller));
        let outcome = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 145, 60.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert!(outcome.repaint);
        assert_eq!(
            *log.borrow(),
            vec![DragPhase::Started],
            "widget muerto: no se despacha Ended con un id obsoleto"
        );
        assert_eq!(input.touch_drag_serial(), None);
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: true,
                cancelled: true,
            }),
            "la remoción del widget convierte el cierre en cancelación"
        );
    }

    #[test]
    fn new_started_clears_touch_capture_end_and_assigns_new_serial() {
        let (mut tree, _scroller, _item, _log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 146, 50.0, 50.0),
            start,
        );
        let first = input.touch_drag_serial().expect("primera captura");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 146, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 146, 60.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert_eq!(input.touch_capture_end().map(|end| end.serial), Some(first));

        // La señal persiste ante cancelaciones sin captura viva: sólo la
        // limpia un `Touch::Started` nuevo o `reset`.
        let _ = input.cancel_touch_gestures(&mut tree);
        assert_eq!(
            input.touch_capture_end().map(|end| end.serial),
            Some(first),
            "cancel_touch_gestures sin captura no descarta la señal"
        );

        // El gesto siguiente limpia la señal anterior e instala un serial
        // nuevo.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 147, 50.0, 50.0),
            start + std::time::Duration::from_millis(200),
        );
        assert_eq!(
            input.touch_capture_end(),
            None,
            "nuevo Touch::Started limpia la señal anterior"
        );
        let second = input
            .touch_drag_serial()
            .expect("segunda captura instalada");
        assert_ne!(second, first, "cada gesto tiene su propio serial");
        assert!(second > first, "la secuencia es monotónica");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 147, 50.0, 50.0),
            start + std::time::Duration::from_millis(250),
        );
        assert_eq!(
            input.touch_capture_end().map(|end| end.serial),
            Some(second),
            "el cierre del gesto nuevo usa su serial"
        );
    }

    #[test]
    fn reset_clears_touch_capture_end_and_keeps_serial_counter() {
        let (mut tree, _scroller, _item, _log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 148, 50.0, 50.0),
            start,
        );
        let before = input.touch_drag_serial().expect("captura instalada");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 148, 50.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        assert!(input.touch_capture_end().is_some());

        input.reset();
        assert_eq!(
            input.touch_capture_end(),
            None,
            "reset limpia la señal de cierre"
        );
        assert_eq!(input.touch_drag_serial(), None);

        // El contador NO se reinicia: una señal consumida antes del reset no
        // puede reaparecer en el gesto siguiente.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 149, 50.0, 50.0),
            start + std::time::Duration::from_millis(100),
        );
        assert_eq!(input.touch_capture_end(), None);
        let after = input
            .touch_drag_serial()
            .expect("captura posterior al reset");
        assert_ne!(after, before, "el serial no se reutiliza tras reset");
    }

    #[test]
    fn cancel_touch_gestures_records_touch_capture_end_with_real_state() {
        // Captura SIN slop: el cierre se registra igualmente, con
        // started=false y cancelled=true.
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 150, 50.0, 50.0),
            start,
        );
        let serial = input.touch_drag_serial().expect("captura instalada");
        let _ = input.cancel_touch_gestures(&mut tree);
        assert!(log.borrow().is_empty(), "sin slop no hay fases");
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: false,
                cancelled: true,
            })
        );

        // Captura YA empezada: Cancelled real y started=true.
        let (mut tree, scroller, item, log) = touch_capture_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 151, 50.0, 50.0),
            start,
        );
        let serial = input.touch_drag_serial().expect("captura instalada");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 151, 60.0, 50.0),
            start + std::time::Duration::from_millis(50),
        );
        let _ = input.cancel_touch_gestures(&mut tree);
        assert_eq!(
            *log.borrow(),
            vec![DragPhase::Started, DragPhase::Cancelled]
        );
        assert_eq!(
            input.touch_capture_end(),
            Some(TouchCaptureEnd {
                serial,
                widget: scroller,
                target: item,
                started: true,
                cancelled: true,
            })
        );
    }

    #[test]
    fn no_long_press_handler_leaves_deadline_quiet() {
        let (mut tree, _scroller, _item, _other) = long_press_fixture();
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 79, 50.0, 50.0),
            start,
        );
        assert_eq!(input.next_touch_long_press_deadline(), None);
        assert_eq!(
            input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_secs(1)),
            InputOutcome::NOTHING,
            "sin handler no hay timer ni dispatch"
        );
    }

    // ==================================================================
    // S-C — SERIAL INTERNO DEL LONG PRESS: señal fiable del gesto
    // confirmado (dedo DOWN) sin timers ni foco. `None` mientras el gesto
    // está pendiente, `Some` tras `Started`, ESTABLE en el resto del gesto,
    // DISTINTO en el siguiente y `None` en todos los cierres.
    // ==================================================================

    #[test]
    fn long_press_serial_is_none_pending_stable_when_active_and_changes_per_gesture() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let mut input = InputState::new();
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "estado nuevo: sin gesto ni serial"
        );

        let start = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 90, 50.0, 50.0),
            start,
        );
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "un gesto PENDIENTE todavía no expone serial"
        );

        assert!(
            input
                .poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500))
                .repaint,
            "la activación despacha Started"
        );
        let first = input
            .active_long_press_serial()
            .expect("activado: serial disponible");
        assert_ne!(first, 0, "el serial asignado nunca es 0");

        // Estable durante el gesto: Moved y polls repetidos conservan el
        // MISMO serial (no es un contador por evento).
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 90, 50.0, 30.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(input.active_long_press_serial(), Some(first));
        assert_eq!(
            input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(900)),
            InputOutcome::NOTHING
        );
        assert_eq!(input.active_long_press_serial(), Some(first));

        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 90, 50.0, 30.0),
            start + std::time::Duration::from_millis(700),
        );
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "UP/Ended cierra la señal"
        );

        // Gesto siguiente: la señal vuelve a `None` en pendiente y estrena
        // serial al activarse.
        let next = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 91, 50.0, 50.0),
            next,
        );
        assert_eq!(input.active_long_press_serial(), None);
        input.poll_touch_long_press(&mut tree, next + std::time::Duration::from_millis(500));
        let second = input
            .active_long_press_serial()
            .expect("segundo gesto activado");
        assert_ne!(second, 0);
        assert_ne!(second, first, "cada gesto tiene su propio serial");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 91, 50.0, 50.0),
            next + std::time::Duration::from_millis(600),
        );
        assert_eq!(input.active_long_press_serial(), None);
    }

    #[test]
    fn long_press_serial_clears_on_touch_cancel_and_gesture_cancel() {
        // `Touch::Cancelled` del sistema.
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 94, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(input.active_long_press_serial().is_some());
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 94, 50.0, 50.0),
            start + std::time::Duration::from_millis(550),
        );
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "Cancelled cierra la captura y la señal"
        );
        assert_eq!(input.active_touch(), None);

        // Pérdida de foco de ventana / Suspended: la app llama a la API de
        // cancelación de gestos.
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 95, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(input.active_long_press_serial().is_some());
        let cancelled = input.cancel_touch_gestures(&mut tree);
        assert!(cancelled.repaint);
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "cancel_touch_gestures cierra la señal"
        );
    }

    #[test]
    fn long_press_serial_clears_when_owner_or_target_is_removed() {
        // El handler de `Started` remueve su target: el poll posterior lo
        // detecta y descarta la captura en la MISMA activación.
        let (mut tree, scroller, item, _other) = long_press_fixture();
        tree.set_on_long_press(
            scroller,
            Box::new(move |tree, _info| {
                if tree.contains(item) {
                    tree.remove(item);
                }
            }),
        );
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 96, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(!tree.contains(item), "el handler removió el target");
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "owner/target removido durante Started: sin señal"
        );

        // Remoción EXTERNA del owner con el gesto ya activo: el siguiente
        // Moved cierra la captura sin despachar ids muertos.
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 97, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        assert!(input.active_long_press_serial().is_some());
        tree.remove(scroller);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 97, 50.0, 50.0),
            start + std::time::Duration::from_millis(600),
        );
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "owner removido: la siguiente ruta del gesto cierra la señal"
        );
    }

    #[test]
    fn long_press_serial_is_none_after_reset_and_counter_is_not_reused() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<LongPressInfo>::new()));
        record_long_press(&mut tree, scroller, &log);
        let start = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 98, 50.0, 50.0),
            start,
        );
        input.poll_touch_long_press(&mut tree, start + std::time::Duration::from_millis(500));
        let before = input
            .active_long_press_serial()
            .expect("primer gesto activado");

        input.reset();
        assert_eq!(
            input.active_long_press_serial(),
            None,
            "reset descarta la captura y su señal"
        );

        // El contador NO se reinicia: una señal consumida antes del reset no
        // puede reaparecer en el gesto siguiente.
        let after_reset = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 99, 50.0, 50.0),
            after_reset,
        );
        assert_eq!(input.active_long_press_serial(), None);
        input.poll_touch_long_press(
            &mut tree,
            after_reset + std::time::Duration::from_millis(500),
        );
        let after = input
            .active_long_press_serial()
            .expect("gesto posterior al reset activado");
        assert_ne!(after, before, "el serial no se reutiliza tras reset");
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 99, 50.0, 50.0),
            after_reset + std::time::Duration::from_millis(600),
        );
        assert_eq!(input.active_long_press_serial(), None);
    }

    // ==================================================================
    // FLING v1: inercia del pan táctil. Reloj inyectado (sin sleeps); el
    // tracker puro cubre ventana/stale/cap/NaN, aquí se cubre la integración
    // con la máquina táctil, el routing por eje y los guards de vida.
    // ==================================================================

    /// Escenario de flick: pan vertical hacia arriba con muestras cada 8 ms.
    /// Deja el offset del pan en 16 px y un tracker con velocidad reciente
    /// (~667 px/s de offset) al soltar.
    fn start_vertical_flick(
        input: &mut InputState,
        tree: &mut WidgetTree,
        base: std::time::Instant,
    ) -> std::time::Instant {
        let ms = |millis| base + std::time::Duration::from_millis(millis);
        feed_at(
            input,
            tree,
            &touch(TouchPhase::Started, 120, 100.0, 150.0),
            base,
        );
        feed_at(
            input,
            tree,
            &touch(TouchPhase::Moved, 120, 100.0, 142.0),
            ms(16),
        );
        feed_at(
            input,
            tree,
            &touch(TouchPhase::Moved, 120, 100.0, 134.0),
            ms(24),
        );
        feed_at(
            input,
            tree,
            &touch(TouchPhase::Ended, 120, 100.0, 130.0),
            ms(32),
        );
        ms(32)
    }

    #[test]
    fn touch_fling_continues_after_ended_with_decreasing_deltas_and_no_layout() {
        let (mut tree, _root, list, _items) = scroll_list();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        assert_eq!(
            tree.scroll_offset(list),
            [0.0, 16.0],
            "el pan 1:1 se conserva antes del momentum"
        );
        assert!(
            input.next_scroll_fling_deadline().is_some(),
            "un flick rápido arma el fling"
        );

        let mut previous = tree.scroll_offset(list)[1];
        let mut deltas = Vec::new();
        for _ in 0..256 {
            let Some(deadline) = input.next_scroll_fling_deadline() else {
                break;
            };
            let now = deadline;
            let outcome = input.poll_scroll_fling(&mut tree, now);
            let current = tree.scroll_offset(list)[1];
            assert!(
                outcome.repaint || current == previous,
                "sin cambio no se pide frame"
            );
            assert!(current >= previous, "el offset nunca retrocede");
            assert!(current <= tree.scroll_max(list)[1] + 0.001);
            deltas.push(current - previous);
            previous = current;
        }
        assert!(deltas.len() >= 5, "el fling dura varios ticks");
        assert!(deltas[0] > 0.0, "el primer tick mueve");
        for pair in deltas[..5].windows(2) {
            assert!(pair[1] < pair[0], "los deltas decrecen: {:?}", &deltas[..5]);
        }
        assert!(previous > 16.0, "el flick continuó tras el Ended");
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "el fling termina y no deja wake pendiente"
        );
        assert!(!tree.needs_layout(vp()), "el fling no invalida layout");
    }

    #[test]
    fn fling_respects_snap_stop_always_and_snaps_when_momentum_ends() {
        use crate::tree::{ScrollSnapAlign, ScrollSnapStop, ScrollSnapStrictness, ScrollSnapType};

        let (mut tree, _root, list, items) = scroll_list();
        tree.set_scroll_snap_type(list, ScrollSnapType::Y(ScrollSnapStrictness::Mandatory));
        for item in &items {
            tree.set_scroll_snap_align(*item, [ScrollSnapAlign::None, ScrollSnapAlign::Start]);
        }
        // Punto de snap en offset 100 (item1); el fling no puede saltarlo.
        tree.set_scroll_snap_stop(items[1], ScrollSnapStop::Always);
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let end = start_vertical_flick(&mut input, &mut tree, base);

        let mut ticks = 0;
        while let Some(deadline) = input.next_scroll_fling_deadline() {
            let _ = input.poll_scroll_fling(&mut tree, deadline);
            ticks += 1;
            assert!(
                tree.scroll_offset(list)[1] <= 100.0 + 0.001,
                "snap-stop Always no se salta: {:?}",
                tree.scroll_offset(list)
            );
            assert!(ticks < 256, "el fling debe terminar");
        }
        assert!(ticks > 0, "el flick arrancó un fling real");

        // El fin del momentum snapea por eje (punto alcanzado = 100).
        let settle = end + Duration::from_millis(1000);
        tree.set_clock_now(settle);
        let _ = tree.advance_animations(settle);
        assert_eq!(tree.scroll_offset(list)[1], 100.0);
    }

    #[test]
    fn slow_stale_and_tap_gestures_do_not_launch_fling() {
        // Tap: Started + Ended sin Moved → sin pan y sin muestra suficiente.
        let (mut tree, _root, _list, _items) = scroll_list();
        let t0 = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 122, 100.0, 150.0),
            t0,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 122, 100.0, 150.0),
            t0,
        );
        assert_eq!(input.next_scroll_fling_deadline(), None, "tap no lanza");

        // Lento: pan real, pero las dos muestras de la ventana solo cubren
        // 0.2 px → velocidad de offset 20 px/s < 80.
        let base = std::time::Instant::now();
        let ms = |millis| base + std::time::Duration::from_millis(millis);
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 123, 100.0, 150.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 123, 100.0, 140.0),
            ms(110),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 123, 100.0, 140.2),
            ms(120),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 123, 100.0, 140.2),
            ms(120),
        );
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "un pan lento no lanza"
        );

        // Stale: el último Moved fue hace 41 ms al soltar.
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 124, 100.0, 150.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 124, 100.0, 135.0),
            base + std::time::Duration::from_millis(16),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 124, 100.0, 135.0),
            base + std::time::Duration::from_millis(57),
        );
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "una muestra stale no lanza"
        );
    }

    #[test]
    fn fling_stops_at_scroll_max_using_the_applied_value() {
        let (mut tree, _root, list, _items) = scroll_list();
        // Casi al tope: el pan clampea a 300 y el fling nace ya sin recorrido.
        tree.set_scroll_offset(list, [0.0, 290.0]);
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 125, 100.0, 150.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 125, 100.0, 80.0),
            base + std::time::Duration::from_millis(16),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 125, 100.0, 80.0),
            base + std::time::Duration::from_millis(16),
        );
        assert_eq!(tree.scroll_offset(list), [0.0, 300.0], "pan clampeado");
        assert!(input.next_scroll_fling_deadline().is_some());
        let deadline = input
            .next_scroll_fling_deadline()
            .expect("deadline del fling");
        let outcome = input.poll_scroll_fling(&mut tree, deadline);
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "sin cambio efectivo no repinta"
        );
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "el clamp absorbe el fling y lo detiene"
        );
        assert_eq!(tree.scroll_offset(list), [0.0, 300.0]);
    }

    #[test]
    fn new_touch_and_cancel_touch_gestures_cancel_fling() {
        let base = std::time::Instant::now();

        // Un Started nuevo cancela el momentum anterior (y resetea tracker).
        let (mut tree, _root, _list, _items) = scroll_list();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        assert!(input.next_scroll_fling_deadline().is_some());
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 126, 50.0, 50.0),
            base + std::time::Duration::from_millis(64),
        );
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "nuevo primer dedo cancela el fling"
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 126, 50.0, 50.0),
            base + std::time::Duration::from_millis(65),
        );

        // cancel_touch_gestures DEBE mirar el fling aunque no haya gesto
        // activo: su guard temprano no puede dejarlo vivo.
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        assert!(input.next_scroll_fling_deadline().is_some());
        let outcome = input.cancel_touch_gestures(&mut tree);
        assert!(outcome.repaint, "cancelar un fling vivo reporta repaint");
        assert_eq!(input.next_scroll_fling_deadline(), None);
        assert_eq!(input.touch_fling.sample_count(), 0);
    }

    #[test]
    fn second_finger_does_not_erase_the_active_finger_tracker() {
        let (mut tree, _root, _list, _items) = scroll_list();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 127, 100.0, 150.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 127, 100.0, 140.0),
            base + std::time::Duration::from_millis(16),
        );
        let before = input.touch_fling.sample_count();
        assert!(before >= 2);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 128, 200.0, 50.0),
            base + std::time::Duration::from_millis(24),
        );
        assert_eq!(
            input.touch_fling.sample_count(),
            before,
            "el segundo dedo ignorado conserva el tracker del primero"
        );
        assert_eq!(input.active_touch(), Some(127));
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 127, 100.0, 140.0),
            base + std::time::Duration::from_millis(25),
        );
    }

    #[test]
    fn removing_the_container_stops_fling_without_panic() {
        let (mut tree, _root, _list, _items) = scroll_list();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        let Some(container) = input
            .scroll_fling
            .and_then(|fling| fling.y)
            .map(|axis| axis.container)
        else {
            panic!("el flick debe armar el eje Y");
        };
        tree.remove(container);
        assert!(!tree.contains(container));
        let now = input
            .next_scroll_fling_deadline()
            .unwrap_or(base + std::time::Duration::from_millis(48));
        let outcome = input.poll_scroll_fling(&mut tree, now);
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "un nodo muerto no mueve ni repinta"
        );
        assert_eq!(input.next_scroll_fling_deadline(), None);
    }

    #[test]
    fn diagonal_fling_routes_each_axis_to_its_own_container() {
        let (mut tree, outer, inner, _items) = nested_horizontal_inner_vertical_outer();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 129, 50.0, 50.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 129, 30.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 129, 30.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        assert_eq!(tree.scroll_offset(inner), [20.0, 0.0]);
        assert_eq!(tree.scroll_offset(outer), [0.0, 20.0]);
        let fling = input.scroll_fling.expect("diagonal con dos ejes");
        assert_eq!(
            fling.x.map(|axis| axis.container),
            Some(inner),
            "X al contenedor horizontal"
        );
        assert_eq!(
            fling.y.map(|axis| axis.container),
            Some(outer),
            "Y al contenedor vertical"
        );

        let deadline = input.next_scroll_fling_deadline().expect("deadline");
        input.poll_scroll_fling(&mut tree, deadline);
        assert!(tree.scroll_offset(inner)[0] > 20.0, "X avanzó con momentum");
        assert!(tree.scroll_offset(outer)[1] > 20.0, "Y avanzó con momentum");
        assert!(!tree.needs_layout(vp()));
    }

    #[test]
    fn touch_capture_never_launches_fling() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        tree.set_on_touch_drag(scroller, Box::new(|_tree, _info| {}));
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 130, 50.0, 50.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 130, 50.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 130, 50.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "una captura S0 suprime el fling"
        );
        assert_eq!(input.touch_fling.sample_count(), 0);
    }

    #[test]
    fn fling_on_scroll_removing_shared_container_is_safe() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let container = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(container),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(400.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(container, true);
        assert!(tree.compute_layout(root, vp()));
        assert!(
            tree.scroll_max(container)[0] > 0.0 && tree.scroll_max(container)[1] > 0.0,
            "fixture: overflow en ambos ejes"
        );
        // El callback del eje X remueve el contenedor COMPARTIDO (X/Y mismo
        // nodo): el eje Y debe revalidar sin leer un id muerto.
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 131, 50.0, 50.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 131, 30.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 131, 30.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        assert!(input.next_scroll_fling_deadline().is_some());
        let deadline = input.next_scroll_fling_deadline().expect("deadline");
        // Registro TARDÍO (después de Ended): si se instalara antes, el pan
        // Moved dispararía el callback y no quedaría nodo para el poll.
        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                if tree.contains(container) {
                    tree.remove(container);
                }
            }),
        );
        // Sin pánico: el setter de X dispara `on_scroll`, que remueve el nodo;
        // el procesamiento de Y solo comprueba `contains`.
        let _ = input.poll_scroll_fling(&mut tree, deadline);
        assert!(!tree.contains(container));
        let second = input
            .next_scroll_fling_deadline()
            .unwrap_or(deadline + std::time::Duration::from_millis(16));
        let _ = input.poll_scroll_fling(&mut tree, second);
        assert_eq!(input.next_scroll_fling_deadline(), None);
    }

    #[test]
    fn wheel_and_mouse_press_cancel_fling() {
        // Rueda: el usuario toma el control del scroll.
        let (mut tree, _root, _list, _items) = scroll_list();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        assert!(input.next_scroll_fling_deadline().is_some());
        feed(&mut input, &mut tree, &wheel_lines(-1.0));
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "la rueda cancela el fling"
        );

        // Press de ratón (aunque no sea el botón izquierdo del flujo normal).
        let (mut tree, _root, _list, _items) = scroll_list();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        assert!(input.next_scroll_fling_deadline().is_some());
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "el press de ratón cancela el fling"
        );
    }

    #[test]
    fn fling_poll_waits_for_deadline_and_caps_dt() {
        let (mut tree, _root, list, _items) = scroll_list();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        let deadline = input
            .next_scroll_fling_deadline()
            .expect("deadline del fling");
        let before = tree.scroll_offset(list);

        // Antes del deadline no hay tick ni cambio de deadline.
        let early = deadline - std::time::Duration::from_millis(1);
        assert_eq!(
            input.poll_scroll_fling(&mut tree, early),
            InputOutcome::NOTHING
        );
        assert_eq!(tree.scroll_offset(list), before);
        assert_eq!(input.next_scroll_fling_deadline(), Some(deadline));

        // dt CERO sintético (last_tick == now): no integra ni pierde el fling;
        // reprograma exactamente un tick y no entra en busy-loop.
        if let Some(state) = input.scroll_fling.as_mut() {
            state.last_tick = deadline;
        }
        assert_eq!(
            input.poll_scroll_fling(&mut tree, deadline),
            InputOutcome::NOTHING
        );
        assert_eq!(tree.scroll_offset(list), before);
        let next = deadline + super::fling::TICK;
        assert_eq!(input.next_scroll_fling_deadline(), Some(next));
        // Repetir con el mismo `now` ya NO integra (el deadline avanzó): no
        // hay busy-loop aunque el loop despierte otra vez en el acto.
        assert_eq!(
            input.poll_scroll_fling(&mut tree, deadline),
            InputOutcome::NOTHING
        );
        assert_eq!(tree.scroll_offset(list), before);

        // Un dt de 10 s se recorta a MAX_DT: el salto es el de 50 ms, no el
        // de 10 s (que podría salir del contenido y perder el clamp fino).
        if let Some(state) = input.scroll_fling.as_mut() {
            state.last_tick = next
                .checked_sub(std::time::Duration::from_secs(10))
                .unwrap_or(next - super::fling::MAX_DT);
        }
        let velocity = input
            .scroll_fling
            .and_then(|state| state.y)
            .map(|axis| axis.velocity)
            .expect("eje Y activo");
        let expected = super::fling::integration_distance(velocity, super::fling::MAX_DT);
        assert!(expected > 0.0);
        let before_cap = tree.scroll_offset(list);
        input.poll_scroll_fling(&mut tree, next);
        let moved = tree.scroll_offset(list)[1] - before_cap[1];
        assert!(
            (moved - expected).abs() < 0.05,
            "dt cap: moved={moved}, expected={expected}"
        );
        assert!(!tree.needs_layout(vp()));
    }

    /// Raíz → outer → lista scrolleable. Al descolgar `outer` de la raíz, la
    /// lista sigue VIVA con `parent = Some(outer)` pero queda dentro de un
    /// subárbol keep-alive no alcanzable (no es un detached de parent None).
    fn detached_descendant_scroller() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let outer = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let list = tree.create_widget(
            Some(outer),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..5 {
            tree.create_widget(
                Some(list),
                Style {
                    size: taffy::Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(list), [0.0, 300.0]);
        (tree, root, outer, list)
    }

    #[test]
    fn fling_stops_when_container_is_detached_keep_alive() {
        let (mut tree, root, outer, list) = detached_descendant_scroller();
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let _ = start_vertical_flick(&mut input, &mut tree, base);
        assert!(input.next_scroll_fling_deadline().is_some());
        // `list` NO tiene parent None: su padre es `outer`. El detach de
        // `outer` deja toda la cadena viva pero fuera de la raíz.
        tree.set_children(root, &[]);
        assert!(tree.contains(outer) && tree.contains(list));
        assert_eq!(tree.parent(outer), None);
        assert_eq!(tree.parent(list), Some(outer));
        let before = tree.scroll_offset(list);
        let deadline = input
            .next_scroll_fling_deadline()
            .expect("deadline del fling");
        let outcome = input.poll_scroll_fling(&mut tree, deadline);
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "un descendiente detached no repinta"
        );
        assert_eq!(tree.scroll_offset(list), before, "no avanza detached");
        assert_eq!(input.next_scroll_fling_deadline(), None);
    }

    #[test]
    fn fling_shared_axis_detached_by_x_on_scroll_skips_y_and_stops() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let container = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(container),
            Style {
                size: taffy::Size {
                    width: length(400.0),
                    height: length(400.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(container, true);
        assert!(tree.compute_layout(root, vp()));

        let base = std::time::Instant::now();
        let mut input = InputState::new();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 132, 50.0, 50.0),
            base,
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 132, 30.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 132, 30.0, 30.0),
            base + std::time::Duration::from_millis(16),
        );
        assert_eq!(tree.scroll_offset(container), [20.0, 20.0]);
        let fling = input.scroll_fling.expect("fling diagonal en el mismo nodo");
        assert_eq!(
            fling.x.map(|axis| axis.container),
            Some(container),
            "X usa el contenedor compartido"
        );
        assert_eq!(
            fling.y.map(|axis| axis.container),
            Some(container),
            "Y usa el mismo contenedor"
        );

        // El callback de X DESCOLGA (no remueve) el nodo compartido. No hay
        // set_scroll_offset reentrante en el handler.
        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                if let Some(root) = tree.root() {
                    tree.set_children(root, &[]);
                }
            }),
        );
        let y_before = tree.scroll_offset(container)[1];
        let deadline = input
            .next_scroll_fling_deadline()
            .expect("deadline del fling");
        input.poll_scroll_fling(&mut tree, deadline);
        assert!(tree.contains(container), "sigue vivo (keep-alive)");
        assert_eq!(tree.parent(container), None, "X lo descolgó de la raíz");
        let after_first = tree.scroll_offset(container);
        assert!(
            after_first[0] > 20.0,
            "el setter de X sí se aplicó: {after_first:?}"
        );
        assert_eq!(
            after_first[1], y_before,
            "Y NO ejecutó su segundo setter tras el detach"
        );

        let second = deadline + super::fling::TICK;
        input.poll_scroll_fling(&mut tree, second);
        assert_eq!(
            input.next_scroll_fling_deadline(),
            None,
            "el siguiente tick detecta el detach y termina el fling"
        );
        assert_eq!(
            tree.scroll_offset(container),
            after_first,
            "el tick de cierre no vuelve a mover ningún eje"
        );
    }

    #[test]
    fn idle_input_has_no_fling_deadline() {
        let (mut tree, _root, _list, _items) = scroll_list();
        let mut input = InputState::new();
        assert_eq!(input.next_scroll_fling_deadline(), None);
        assert_eq!(
            input.poll_scroll_fling(&mut tree, std::time::Instant::now()),
            InputOutcome::NOTHING
        );
        assert_eq!(input.next_scroll_fling_deadline(), None);
    }

    // ==================================================================
    // W5b: right click de macOS → menú contextual neutral.
    // ==================================================================

    /// Cuenta los descendientes vivos de `id` (sin incluirlo). Sirve para
    /// comprobar que un right click NO creó tiradores (widgets hijos) bajo el
    /// editor sin tocar campos privados de `TextField`/`TextArea`.
    fn descendant_count(tree: &WidgetTree, id: WidgetId) -> usize {
        tree.children(id)
            .iter()
            .map(|child| 1 + descendant_count(tree, *child))
            .sum()
    }

    /// Raíz + contenedor 200×100 con un hijo 40×40 en el origen: el punto
    /// (20,20) pega al HIJO y resuelve al contenedor como ancestro con
    /// handler de menú contextual.
    fn context_menu_fixture() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let container = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(container),
            Style {
                size: taffy::Size {
                    width: length(40.0),
                    height: length(40.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(child, false);
        tree.set_focusable(container, true);
        assert!(tree.compute_layout(root, vp()));
        (tree, root, container, child)
    }

    #[test]
    fn right_press_invokes_nearest_context_ancestor_once_with_logical_position() {
        let (mut tree, _root, container, child) = context_menu_fixture();
        assert_eq!(hit_test(&tree, VIEWPORT, [20.0, 20.0]), Some(child));
        let calls = Rc::new(RefCell::new(Vec::<([f32; 2], WidgetId)>::new()));
        let calls_in = calls.clone();
        tree.set_on_context_menu(
            container,
            Box::new(move |_tree, id, position| {
                calls_in.borrow_mut().push((position, id));
            }),
        );

        let mut input = InputState::new();
        // Físico (40,40) a escala 2 → lógico (20,20): el handler recibe la
        // posición LÓGICA ya convertida, no la física del evento.
        input.handle_window_event(&mut tree, VIEWPORT, &cursor_moved(40.0, 40.0), 2.0);
        let outcome = input.handle_window_event(&mut tree, VIEWPORT, &press_right(), 2.0);
        assert_eq!(
            calls.borrow().as_slice(),
            &[([20.0, 20.0], container)],
            "un press = UNA invocación, sobre el ancestro con handler"
        );
        assert!(outcome.repaint && !outcome.cursor_changed);

        // El release del botón derecho NO repite ni produce click.
        let outcome = input.handle_window_event(&mut tree, VIEWPORT, &release_right(), 2.0);
        assert_eq!(outcome, InputOutcome::NOTHING);
        assert_eq!(calls.borrow().len(), 1);

        // Un segundo press invoca otra vez: el take/restore del árbol
        // conserva el handler mientras el objetivo sigue vivo.
        let outcome = input.handle_window_event(&mut tree, VIEWPORT, &press_right(), 2.0);
        assert!(outcome.repaint);
        assert_eq!(calls.borrow().len(), 2);
        assert_eq!(calls.borrow()[1], ([20.0, 20.0], container));
    }

    #[test]
    fn right_press_without_context_handler_is_noop() {
        let (mut tree, _root, _container, _child) = context_menu_fixture();
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(20.0, 20.0));
        let outcome = feed(&mut input, &mut tree, &press_right());
        assert_eq!(
            outcome,
            InputOutcome::NOTHING,
            "sin handler de menú contextual no hay repaint"
        );
        assert_eq!(tree.focused(), None, "el right press no enfoca");
        assert_eq!(
            feed(&mut input, &mut tree, &release_right()),
            InputOutcome::NOTHING
        );
    }

    #[test]
    fn right_press_context_handler_self_removal_is_stale_safe() {
        let (mut tree, root, container, _child) = context_menu_fixture();
        let calls = Rc::new(Cell::new(0u32));
        let calls_in = calls.clone();
        tree.set_on_context_menu(
            container,
            Box::new(move |tree, id, _position| {
                calls_in.set(calls_in.get() + 1);
                // El propio handler elimina su widget: el take/restore NO debe
                // resucitar el handler ni invocar ids obsoletos.
                tree.remove(id);
            }),
        );

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(20.0, 20.0));
        let outcome = feed(&mut input, &mut tree, &press_right());
        assert!(outcome.repaint);
        assert_eq!(calls.get(), 1);
        assert!(!tree.contains(container));

        // Ids stale directos: no-op silencioso, sin pánico.
        assert!(!tree.try_invoke_on_context_menu(container, [1.0, 2.0]));
        assert_eq!(tree.context_menu_ancestor_or_self(container), None);

        // Un right press posterior pega a la raíz (sin handler): nada.
        let outcome = feed(&mut input, &mut tree, &press_right());
        assert_eq!(outcome, InputOutcome::NOTHING);
        assert_eq!(calls.get(), 1);

        // Un widget nuevo en el árbol no hereda el handler del slot muerto.
        let fresh = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(30.0),
                    height: length(30.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        assert!(!tree.try_invoke_on_context_menu(fresh, [0.0, 0.0]));
        assert_eq!(tree.context_menu_ancestor_or_self(fresh), None);
    }

    #[test]
    fn left_click_and_focus_paths_are_unaffected_by_context_menu_handler() {
        let (mut tree, _root, container, _child) = context_menu_fixture();
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            container,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let menus = Rc::new(Cell::new(0u32));
        let menus_in = menus.clone();
        tree.set_on_context_menu(
            container,
            Box::new(move |_tree, _id, _position| {
                menus_in.set(menus_in.get() + 1);
            }),
        );

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(20.0, 20.0));
        feed(&mut input, &mut tree, &press());
        assert_eq!(
            tree.focused(),
            Some(container),
            "el click izquierdo conserva su click-to-focus"
        );
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 1, "on_click izquierdo intacto");
        assert_eq!(menus.get(), 0, "el click izquierdo NO abre el menú");

        feed(&mut input, &mut tree, &press_right());
        assert_eq!(menus.get(), 1, "el right press abre el menú UNA vez");
        assert_eq!(clicks.get(), 1, "el right press no dispara on_click");
        assert_eq!(
            tree.focused(),
            Some(container),
            "el right press no mueve el foco"
        );
        feed(&mut input, &mut tree, &release_right());
        assert_eq!(menus.get(), 1, "el release derecho no repite el menú");
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn right_press_on_text_field_opens_native_menu_without_moving_state() {
        let guard = install_fake(FakeShowMode::Echo);
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        assert!(tree.compute_layout(root, vp()));
        let selection_before = field.state().borrow().selection();
        let cursor_before = field.state().borrow().cursor();
        let descendants_before = descendant_count(&tree, field.widget());

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(40.0, 12.0));
        let outcome = feed(&mut input, &mut tree, &press_right());
        assert!(outcome.repaint, "el handler W1 se invocó");

        assert_eq!(field.state().borrow().selection(), selection_before);
        assert_eq!(field.state().borrow().cursor(), cursor_before);
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        assert_eq!(
            descendant_count(&tree, field.widget()),
            descendants_before,
            "attach_handles=false no crea tiradores"
        );
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el presenter falso recibió la petición nativa"
        );
    }

    #[test]
    fn right_press_on_unfocused_text_field_preserves_focus_and_dispatches_action() {
        let guard = install_fake(FakeShowMode::Echo);
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        let other = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(80.0),
                    height: length(36.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(other, true);
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, vp()));
        tree.set_focus(Some(other));
        tree.set_ime_active(other, true);
        assert_eq!(tree.focused(), Some(other));
        assert_eq!(tree.ime_active(), Some(other));
        let selection_before = field.state().borrow().selection();
        let cursor_before = field.state().borrow().cursor();

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(40.0, 12.0));
        assert!(feed(&mut input, &mut tree, &press_right()).repaint);

        // Owner NO enfocado: el right click conserva foco e IME exactos.
        assert_eq!(tree.focused(), Some(other));
        assert_eq!(tree.ime_active(), Some(other));
        assert_eq!(field.state().borrow().selection(), selection_before);
        assert_eq!(field.state().borrow().cursor(), cursor_before);

        // La acción del menú nativo llega al dispatcher REAL del editor: Cut
        // elimina la selección aunque el owner no tuviera foco.
        let token = guard
            .fake()
            .borrow()
            .shows
            .last()
            .map(|request| request.token)
            .expect("petición nativa registrada");
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Cut,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(field.state().borrow().text(), " María");
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "el dispatch real del menú enfoca el owner para aplicar la acción"
        );
    }

    #[test]
    fn right_press_on_text_area_opens_native_menu_without_moving_state() {
        let guard = install_fake(FakeShowMode::Echo);
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 320.0,
                height: 160.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, "uno dos tres");
        area.state().borrow_mut().set_selection(0, 3);
        area.sync_visuals(&mut tree);
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert!(tree.compute_layout(root, vp()));
        let _ = tree.run_post_layout_hooks();
        let selection_before = area.state().borrow().selection();
        let cursor_before = area.state().borrow().cursor();
        let descendants_before = descendant_count(&tree, area.widget());

        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(20.0, 20.0));
        let outcome = feed(&mut input, &mut tree, &press_right());
        assert!(outcome.repaint, "el handler W1 se invocó");

        assert_eq!(area.state().borrow().selection(), selection_before);
        assert_eq!(area.state().borrow().cursor(), cursor_before);
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(
            descendant_count(&tree, area.widget()),
            descendants_before,
            "attach_handles=false no crea tiradores"
        );
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el presenter falso recibió la petición nativa"
        );
    }

    #[test]
    fn right_press_outside_editor_does_not_open_menu() {
        let guard = install_fake(FakeShowMode::Echo);
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let _field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 220.0,
                height: 36.0,
                ..TextFieldOpts::default()
            },
        );
        assert!(tree.compute_layout(root, vp()));

        let mut input = InputState::new();
        // (350,250) cae en la raíz, FUERA del campo: sin handler en la cadena.
        feed(&mut input, &mut tree, &cursor_moved(350.0, 250.0));
        let outcome = feed(&mut input, &mut tree, &press_right());
        assert_eq!(outcome, InputOutcome::NOTHING);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            0,
            "un right click fuera del editor no abre menú"
        );
        assert_eq!(tree.focused(), None);
    }

    // ==================================================================
    // W1 — DOBLE TAP OPT-IN. Reloj INYECTADO (sin sleeps). La pareja se
    // registra en cada tap confirmado, solo si resuelve un `on_double_tap`;
    // el dispatch va DESPUÉS del click del segundo tap.
    // ==================================================================

    /// Root columna NO enfocable con tres hijos fijos: `other` (120×30, foco
    /// previo en los tests), `a` (220×100 en y=30..130) y `b` (220×100 en
    /// y=130..230). Puntos útiles: A=(50,50), B=(50,150).
    fn double_tap_fixture() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_focusable(root, false);
        let fixed = |width: f32, height: f32| Style {
            size: taffy::Size {
                width: length(width),
                height: length(height),
            },
            flex_shrink: 0.0,
            ..Style::default()
        };
        let other = tree.create_widget(Some(root), fixed(120.0, 30.0), Paint::None);
        let a = tree.create_widget(Some(root), fixed(220.0, 100.0), Paint::None);
        let b = tree.create_widget(Some(root), fixed(220.0, 100.0), Paint::None);
        tree.set_focusable(other, true);
        tree.set_focusable(a, true);
        assert!(tree.compute_layout(root, vp()));
        (tree, a, b, other)
    }

    fn record_double_tap(
        tree: &mut WidgetTree,
        id: WidgetId,
        log: &Rc<RefCell<Vec<DoubleTapInfo>>>,
    ) {
        let log = log.clone();
        tree.set_on_double_tap(
            id,
            Box::new(move |_tree, info| log.borrow_mut().push(*info)),
        );
    }

    /// Un tap sintético con `Started` y `Ended` en el MISMO punto e instante.
    fn tap_at(
        input: &mut InputState,
        tree: &mut WidgetTree,
        finger: u64,
        x: f64,
        y: f64,
        at: std::time::Instant,
    ) {
        tap_span(input, tree, finger, x, y, at, at);
    }

    /// Un tap con `Started`/`Ended` separados: el delay del doble tap se mide
    /// `Ended`→`Ended`, así que el instante del `Ended` es el relevante.
    fn tap_span(
        input: &mut InputState,
        tree: &mut WidgetTree,
        finger: u64,
        x: f64,
        y: f64,
        started: std::time::Instant,
        ended: std::time::Instant,
    ) {
        let _ = feed_at(
            input,
            tree,
            &touch(TouchPhase::Started, finger, x, y),
            started,
        );
        let _ = feed_at(input, tree, &touch(TouchPhase::Ended, finger, x, y), ended);
    }

    // ------------------------------------------------------------------
    // W1.1 Mismo handler y mismo punto: dispara UNA vez, con la posición de
    //      `Started` y el target crudo, DESPUÉS de los dos clicks normales.
    //      Los `Touch.id` secuenciales distintos no impiden emparejar.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_same_handler_and_point_fires_once_after_both_clicks() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        let order: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let log_in = log.clone();
        let order_in = order.clone();
        tree.set_on_double_tap(
            a,
            Box::new(move |_tree, info| {
                log_in.borrow_mut().push(*info);
                order_in.borrow_mut().push("double");
            }),
        );
        let click_order = order.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| click_order.borrow_mut().push("click")),
        );

        let base = std::time::Instant::now();
        let mut input = InputState::new();
        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        assert_eq!(*order.borrow(), vec!["click"], "un tap = un click");
        assert!(log.borrow().is_empty(), "un solo tap no dispara doble tap");

        // Segundo dedo distinto (id 2): el id NO se compara entre gestos.
        tap_at(
            &mut input,
            &mut tree,
            2,
            50.0,
            50.0,
            base + std::time::Duration::from_millis(100),
        );
        assert_eq!(
            *order.borrow(),
            vec!["click", "click", "double"],
            "los dos clicks se disparan ANTES del handler de doble tap"
        );
        assert_eq!(log.borrow().len(), 1, "exactamente una invocación");
        assert_eq!(log.borrow()[0].position, [50.0, 50.0]);
        assert_eq!(log.borrow()[0].target, a);
    }

    // ------------------------------------------------------------------
    // W1.1b Una captura de long press PENDIENTE no invalida la pareja: sin
    //       poll de activación el gesto es un tap corto, los dos clicks se
    //       disparan y el doble tap también. El long press no llega a correr.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_pending_long_press_capture_keeps_the_pair() {
        let (mut tree, scroller, item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        let order: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let long_calls = Rc::new(Cell::new(0u32));

        let log_in = log.clone();
        let order_in = order.clone();
        tree.set_on_double_tap(
            scroller,
            Box::new(move |_tree, info| {
                log_in.borrow_mut().push(*info);
                order_in.borrow_mut().push("double");
            }),
        );
        let click_order = order.clone();
        tree.set_on_click(
            scroller,
            Box::new(move |_tree, _id| click_order.borrow_mut().push("click")),
        );
        let long_calls_in = long_calls.clone();
        tree.set_on_long_press(
            scroller,
            Box::new(move |_tree, _info| long_calls_in.set(long_calls_in.get() + 1)),
        );

        let base = std::time::Instant::now();
        let mut input = InputState::new();
        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        assert_eq!(*order.borrow(), vec!["click"], "un tap = un click");
        assert!(log.borrow().is_empty());

        // Segundo tap CORTO (100 ms) sobre la misma captura de long press:
        // el deadline no vence y el gesto sigue siendo un tap.
        tap_at(
            &mut input,
            &mut tree,
            2,
            50.0,
            50.0,
            base + std::time::Duration::from_millis(100),
        );
        assert_eq!(
            *order.borrow(),
            vec!["click", "click", "double"],
            "la captura pendiente de long press no bloquea el doble tap"
        );
        assert_eq!(
            long_calls.get(),
            0,
            "sin poll de activación el long press no corre"
        );
        assert_eq!(log.borrow().len(), 1, "el doble tap sí dispara");
        assert_eq!(
            log.borrow()[0].target,
            item,
            "target crudo del segundo tap (el handler vive en el ancestro)"
        );
    }

    // ------------------------------------------------------------------
    // W1.2 Distancia euclídea entre inicios: 24 px exactos emparejan; más
    //      allá no, y el tap no coincidente REEMPLAZA el registro.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_distance_includes_the_24px_edge_and_replaces_beyond() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        tap_at(
            &mut input,
            &mut tree,
            2,
            74.0,
            50.0,
            base + std::time::Duration::from_millis(100),
        );
        assert_eq!(log.borrow().len(), 1, "24 px exactos emparejan");

        // Nueva pareja desde (74,50): 24.5 px queda FUERA del umbral.
        tap_at(
            &mut input,
            &mut tree,
            3,
            74.0,
            50.0,
            base + std::time::Duration::from_millis(200),
        );
        tap_at(
            &mut input,
            &mut tree,
            4,
            98.5,
            50.0,
            base + std::time::Duration::from_millis(250),
        );
        assert_eq!(log.borrow().len(), 1, "24.5 px no emparejan");

        // El tap 4 reemplazó el registro: 24 px exactos desde (98.5,50).
        tap_at(
            &mut input,
            &mut tree,
            5,
            122.5,
            50.0,
            base + std::time::Duration::from_millis(300),
        );
        assert_eq!(
            log.borrow().len(),
            2,
            "el tap no coincidente reemplazó la pareja"
        );
        assert_eq!(log.borrow()[1].position, [122.5, 50.0]);
    }

    // ------------------------------------------------------------------
    // W1.3 Ventana Ended→Ended: 300 ms exactos emparejan; 301 ms no, y el
    //      registro se reemplaza para la pareja siguiente.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_delay_includes_the_300ms_edge_and_replaces_beyond() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let ms = std::time::Duration::from_millis;

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        // Started 250 ms, Ended 300 ms después del primer Ended: borde.
        tap_span(
            &mut input,
            &mut tree,
            2,
            50.0,
            50.0,
            base + ms(250),
            base + ms(300),
        );
        assert_eq!(log.borrow().len(), 1, "300 ms exactos emparejan");

        // Nueva pareja termina en base+400; 301 ms después NO empareja.
        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(400));
        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(701));
        assert_eq!(log.borrow().len(), 1, "301 ms no emparejan");

        // Reemplazo confirmado: 300 ms exactos tras base+701.
        tap_at(&mut input, &mut tree, 5, 50.0, 50.0, base + ms(1001));
        assert_eq!(log.borrow().len(), 2, "la pareja se reemplazó");
    }

    // ------------------------------------------------------------------
    // W1.3b Reloj regresivo: un `now` ANTERIOR al `Ended` guardado no
    //       empareja (falla cerrada). El tap se gestiona como no coincidente
    //       y reemplaza la pareja; una pareja posterior monotónica sí dispara.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_regressive_clock_never_matches_and_replaces() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_in = clicks.clone();
        tree.set_on_click(
            a,
            Box::new(move |_tree, _id| clicks_in.set(clicks_in.get() + 1)),
        );
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut input = InputState::new();

        // Primer tap Ended en base+400: la pareja guarda ese instante.
        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base + ms(400));
        assert_eq!(clicks.get(), 1, "el primer tap dispara su click");
        assert!(log.borrow().is_empty());

        // Segundo tap con `now` ANTERIOR (base+100): ninguna ventana temporal
        // puede validarlo y no debe disparar el doble tap.
        tap_at(&mut input, &mut tree, 2, 50.0, 50.0, base + ms(100));
        assert_eq!(
            clicks.get(),
            2,
            "el click normal del segundo tap sigue disparándose"
        );
        assert!(
            log.borrow().is_empty(),
            "un reloj regresivo no empareja (falla cerrada)"
        );

        // El tap regresivo reemplazó la pareja: base+350 está 250 ms después
        // de su Ended (válido), pero 50 ms ANTES del primer Ended (inválido
        // si no se hubiera reemplazado).
        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(350));
        assert_eq!(clicks.get(), 3, "el tercer tap dispara su click");
        assert_eq!(
            log.borrow().len(),
            1,
            "la pareja nueva (monotónica) sí dispara"
        );
        assert_eq!(log.borrow()[0].target, a);
    }

    // ------------------------------------------------------------------
    // W1.4 Handlers distintos: el ancestro resuelto debe ser el MISMO widget.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_requires_the_same_resolved_handler() {
        let (mut tree, a, b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        record_double_tap(&mut tree, b, &log);
        let base = std::time::Instant::now();
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base); // A
        tap_at(
            &mut input,
            &mut tree,
            2,
            50.0,
            150.0,
            base + std::time::Duration::from_millis(100),
        ); // B
        assert!(log.borrow().is_empty(), "handlers distintos no emparejan");

        tap_at(
            &mut input,
            &mut tree,
            3,
            50.0,
            150.0,
            base + std::time::Duration::from_millis(200),
        );
        assert_eq!(log.borrow().len(), 1, "la pareja B,B sí dispara");
        assert_eq!(log.borrow()[0].target, b);
        assert_eq!(log.borrow()[0].position, [50.0, 150.0]);
    }

    // ------------------------------------------------------------------
    // W1.5 Sin opt-in en un tap intermedio: no se registra y la pareja
    //      anterior se descarta (no se cruza la secuencia).
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_without_opt_in_never_registers_and_breaks_the_pair() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let mut input = InputState::new();
        let ms = std::time::Duration::from_millis;

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base); // registra A
        tap_at(&mut input, &mut tree, 2, 50.0, 150.0, base + ms(50)); // B sin handler
        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(100)); // nuevo primero
        assert!(
            log.borrow().is_empty(),
            "el tap sin opt-in descarta la pareja previa"
        );

        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(150));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");
    }

    // ------------------------------------------------------------------
    // W1.6 Segundo dedo: cancela/descarta la pareja pendiente aunque el
    //      primer dedo no tuviera captura. El cierre posterior del primer
    //      dedo es un tap NUEVO, no un doble tap.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_second_finger_discards_pending_pair() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base); // registra A
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 2, 50.0, 50.0),
            base + ms(50),
        );
        // Segundo dedo sobre otro punto: no inicia gesto y descarta la pareja.
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 3, 50.0, 150.0),
            base + ms(60),
        );
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 2, 50.0, 50.0),
            base + ms(100),
        );
        assert!(
            log.borrow().is_empty(),
            "el cierre del primer dedo es un tap nuevo (sin pareja)"
        );

        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(150));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");
    }

    // ------------------------------------------------------------------
    // W1.7 Pan: un gesto con scroll descarta la pareja y su tap posterior
    //      arranca una secuencia nueva.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_pan_discards_pending_pair() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, scroller, &log);
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base); // registra
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 2, 50.0, 50.0),
            base + ms(50),
        );
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 2, 50.0, 20.0),
            base + ms(100),
        );
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 2, 50.0, 20.0),
            base + ms(150),
        );
        assert_eq!(
            tree.scroll_offset(scroller),
            [0.0, 30.0],
            "fixture: el gesto hizo pan"
        );

        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(200));
        assert!(
            log.borrow().is_empty(),
            "el pan descartó la pareja y el tap posterior es el primero"
        );
        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(250));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");
    }

    // ------------------------------------------------------------------
    // W1.8 Long press ACTIVADO: nunca forma parte de un doble tap. La
    //      captura pendiente por sí sola NO invalida la pareja; el poll que
    //      activa el gesto sí la descarta, y taps cortos posteriores abren
    //      una pareja nueva.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_long_press_activation_discards_pending_pair() {
        let (mut tree, scroller, _item, _other) = long_press_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        let long_calls = Rc::new(Cell::new(0u32));
        record_double_tap(&mut tree, scroller, &log);
        let long_calls_in = long_calls.clone();
        tree.set_on_long_press(
            scroller,
            Box::new(move |_tree, _info| long_calls_in.set(long_calls_in.get() + 1)),
        );
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base); // registra
        let second = base + ms(100);
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 2, 50.0, 50.0),
            second,
        );
        // La captura queda PENDIENTE sin tocar la pareja; la ACTIVACIÓN del
        // deadline es la que la descarta.
        let _ = input.poll_touch_long_press(&mut tree, second + ms(500));
        assert_eq!(long_calls.get(), 1, "el deadline activó el long press");
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 2, 50.0, 50.0),
            second + ms(600),
        );
        assert!(
            log.borrow().is_empty(),
            "un long press activado no puede ser la mitad de un doble tap"
        );

        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(700));
        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(750));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");
    }

    // ------------------------------------------------------------------
    // W1.9 Touch::Cancelled descarta la pareja pendiente.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_touch_cancel_discards_pending_pair() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base); // registra
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 2, 50.0, 50.0),
            base + ms(50),
        );
        let _ = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Cancelled, 2, 50.0, 50.0),
            base + ms(80),
        );
        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(100));
        assert!(
            log.borrow().is_empty(),
            "la cancelación descartó la pareja; el tap 3 es el primero"
        );

        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(150));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");
    }

    // ------------------------------------------------------------------
    // W1.10 cancel_touch_gestures (sin gesto activo) y reset limpian la
    //       pareja pendiente.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_cancel_gestures_and_reset_discard_pending_pair() {
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;

        // cancel_touch_gestures con SOLO la pareja pendiente (sin toque vivo).
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let mut input = InputState::new();
        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        let _ = input.cancel_touch_gestures(&mut tree);
        tap_at(&mut input, &mut tree, 2, 50.0, 50.0, base + ms(50));
        assert!(
            log.borrow().is_empty(),
            "cancel_touch_gestures descartó la pareja"
        );
        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(100));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");

        // reset: el estado completo (incluida la pareja) se olvida.
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let mut input = InputState::new();
        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        input.reset();
        tap_at(&mut input, &mut tree, 2, 50.0, 50.0, base + ms(50));
        assert!(log.borrow().is_empty(), "reset descartó la pareja");
        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(100));
        assert_eq!(log.borrow().len(), 1, "la pareja nueva sí dispara");
    }

    // ------------------------------------------------------------------
    // W1.11 Tercer tap: al disparar se limpia el registro, así que el tercer
    //       tap inicia una pareja nueva y no re-dispara.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_third_tap_starts_a_new_pair_without_refiring() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        tap_at(&mut input, &mut tree, 2, 50.0, 50.0, base + ms(100));
        assert_eq!(log.borrow().len(), 1, "la primera pareja disparó");

        tap_at(&mut input, &mut tree, 3, 50.0, 50.0, base + ms(200));
        assert_eq!(log.borrow().len(), 1, "el tercer tap no re-dispara");

        tap_at(&mut input, &mut tree, 4, 50.0, 50.0, base + ms(300));
        assert_eq!(log.borrow().len(), 2, "el tercer tap abre la pareja 3-4");
    }

    // ------------------------------------------------------------------
    // W1.12 Widget removido entre taps: el handler muerto no se invoca y el
    //       registro se descarta sin pánico por id obsoleto.
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_removed_widget_never_fires() {
        let (mut tree, a, _b, _other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        let base = std::time::Instant::now();
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        tree.remove(a);
        // El hit ya no encuentra `a`: cae en la raíz (sin handler).
        tap_at(
            &mut input,
            &mut tree,
            2,
            50.0,
            50.0,
            base + std::time::Duration::from_millis(100),
        );
        assert!(log.borrow().is_empty(), "el handler muerto no se invoca");
    }

    // ------------------------------------------------------------------
    // W1.13 Foco/IME: el doble tap no altera el foco ni abre el IME por sí
    //       mismo (el segundo tap deja el foco donde el primero lo puso).
    // ------------------------------------------------------------------
    #[test]
    fn double_tap_keeps_focus_and_ime_untouched() {
        let (mut tree, a, _b, other) = double_tap_fixture();
        let log = Rc::new(RefCell::new(Vec::<DoubleTapInfo>::new()));
        record_double_tap(&mut tree, a, &log);
        tree.set_focus(Some(other));
        assert_eq!(tree.ime_active(), None);
        let base = std::time::Instant::now();
        let mut input = InputState::new();

        tap_at(&mut input, &mut tree, 1, 50.0, 50.0, base);
        assert_eq!(
            tree.focused(),
            Some(a),
            "el tap normal aplica el click-to-focus existente"
        );
        tap_at(
            &mut input,
            &mut tree,
            2,
            50.0,
            50.0,
            base + std::time::Duration::from_millis(100),
        );
        assert_eq!(log.borrow().len(), 1, "el doble tap disparó");
        assert_eq!(tree.focused(), Some(a), "el doble tap no mueve el foco");
        assert_eq!(tree.ime_active(), None, "el doble tap no abre el IME");
    }

    // ==================================================================
    // MOUSE MULTI-CLICK (estilo NSEvent.clickCount). Prefijo
    // `mouse_multi_click_`: el conteo se calcula en cada Press del botón
    // izquierdo con reloj inyectado y solo es observable dentro de
    // click/click_at; touch siempre lo deja en 1 y un drag lo reinicia.
    // ==================================================================

    /// Fixture: `a` (0..100) y `b` (50..150, encima en el solape) con
    /// handlers `click_at` que registran el `pointer_click_count` vigente.
    type MultiClickFixture = (
        WidgetTree,
        WidgetId,
        WidgetId,
        Rc<RefCell<Vec<u8>>>,
        Rc<RefCell<Vec<u8>>>,
    );

    fn multi_click_fixture() -> MultiClickFixture {
        let (mut tree, _root, a, b) = overlap_tree();
        let a_counts = Rc::new(RefCell::new(Vec::new()));
        let a_in = Rc::clone(&a_counts);
        tree.set_on_click_at(
            a,
            Box::new(move |tree, _id, _position| {
                a_in.borrow_mut().push(tree.pointer_click_count());
            }),
        );
        let b_counts = Rc::new(RefCell::new(Vec::new()));
        let b_in = Rc::clone(&b_counts);
        tree.set_on_click_at(
            b,
            Box::new(move |tree, _id, _position| {
                b_in.borrow_mut().push(tree.pointer_click_count());
            }),
        );
        (tree, a, b, a_counts, b_counts)
    }

    /// Click completo (mover + press + release) con `now` inyectado.
    fn mouse_click_at(input: &mut InputState, tree: &mut WidgetTree, x: f64, y: f64, now: Instant) {
        feed_at(input, tree, &cursor_moved(x, y), now);
        feed_at(input, tree, &press(), now);
        feed_at(input, tree, &release(), now);
    }

    #[test]
    fn mouse_multi_click_two_then_three_presses_increment() {
        let (mut tree, _a, _b, a_counts, b_counts) = multi_click_fixture();
        let mut input = InputState::new();
        let base = Instant::now();
        mouse_click_at(&mut input, &mut tree, 25.0, 50.0, base);
        mouse_click_at(
            &mut input,
            &mut tree,
            25.0,
            50.0,
            base + Duration::from_millis(100),
        );
        mouse_click_at(
            &mut input,
            &mut tree,
            25.0,
            50.0,
            base + Duration::from_millis(200),
        );
        assert_eq!(
            *a_counts.borrow(),
            vec![1, 2, 3],
            "presses rápidos en el mismo punto suben el conteo"
        );
        assert!(
            b_counts.borrow().is_empty(),
            "el otro objetivo no participa"
        );
    }

    #[test]
    fn mouse_multi_click_outside_time_or_slop_restarts_at_one() {
        // Fuera de la ventana temporal (500 ms): reinicia.
        let (mut tree, _a, _b, a_counts, _b_counts) = multi_click_fixture();
        let mut input = InputState::new();
        let base = Instant::now();
        mouse_click_at(&mut input, &mut tree, 25.0, 50.0, base);
        mouse_click_at(
            &mut input,
            &mut tree,
            25.0,
            50.0,
            base + Duration::from_millis(501),
        );
        assert_eq!(*a_counts.borrow(), vec![1, 1], "fuera de tiempo → 1");

        // Dentro de tiempo pero a más de 4 px del press anterior: reinicia.
        let (mut tree, _a, _b, a_counts, _b_counts) = multi_click_fixture();
        let mut input = InputState::new();
        mouse_click_at(&mut input, &mut tree, 25.0, 50.0, base);
        mouse_click_at(
            &mut input,
            &mut tree,
            30.0,
            50.0,
            base + Duration::from_millis(100),
        );
        assert_eq!(*a_counts.borrow(), vec![1, 1], "fuera del slop → 1");
    }

    #[test]
    fn mouse_multi_click_different_target_restarts_at_one() {
        let (mut tree, _a, _b, a_counts, b_counts) = multi_click_fixture();
        let mut input = InputState::new();
        let base = Instant::now();
        mouse_click_at(&mut input, &mut tree, 25.0, 50.0, base);
        mouse_click_at(
            &mut input,
            &mut tree,
            120.0,
            50.0,
            base + Duration::from_millis(100),
        );
        assert_eq!(*a_counts.borrow(), vec![1]);
        assert_eq!(*b_counts.borrow(), vec![1], "distinto target → 1");
    }

    #[test]
    fn mouse_multi_click_touch_always_counts_one() {
        let (mut tree, _a, _b, a_counts, _b_counts) = multi_click_fixture();
        let mut input = InputState::new();
        let base = Instant::now();
        mouse_click_at(&mut input, &mut tree, 25.0, 50.0, base);
        mouse_click_at(
            &mut input,
            &mut tree,
            25.0,
            50.0,
            base + Duration::from_millis(100),
        );
        assert_eq!(*a_counts.borrow(), vec![1, 2]);
        // Un tap táctil posterior NO hereda el multi-click del ratón y su
        // despacho ve siempre 1.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 9, 25.0, 50.0),
            base + Duration::from_millis(150),
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 9, 25.0, 50.0),
            base + Duration::from_millis(150),
        );
        assert_eq!(*a_counts.borrow(), vec![1, 2, 1], "touch → 1");
    }

    #[test]
    fn mouse_multi_click_drag_resets_the_sequence() {
        let (mut tree, a, _b, a_counts, _b_counts) = multi_click_fixture();
        tree.set_on_drag(a, Box::new(|_tree, _info| {}));
        let mut input = InputState::new();
        let base = Instant::now();
        mouse_click_at(&mut input, &mut tree, 25.0, 50.0, base);
        // Segundo press (sería count 2) seguido de un movimiento que supera
        // DRAG_SLOP_PX: el drag suprime el click y reinicia el conteo.
        feed_at(
            &mut input,
            &mut tree,
            &cursor_moved(25.0, 50.0),
            base + Duration::from_millis(100),
        );
        feed_at(
            &mut input,
            &mut tree,
            &press(),
            base + Duration::from_millis(100),
        );
        feed_at(
            &mut input,
            &mut tree,
            &cursor_moved(30.0, 50.0),
            base + Duration::from_millis(150),
        );
        feed_at(
            &mut input,
            &mut tree,
            &release(),
            base + Duration::from_millis(150),
        );
        assert_eq!(*a_counts.borrow(), vec![1], "el drag suprime el click");
        // El siguiente press arranca en 1, no en 3.
        mouse_click_at(
            &mut input,
            &mut tree,
            25.0,
            50.0,
            base + Duration::from_millis(200),
        );
        assert_eq!(*a_counts.borrow(), vec![1, 1], "drag reinicia el conteo");
    }

    // ------------------------------------------------------------------
    // N2: arrastre del thumb del indicador NATIVO con ratón.
    // ------------------------------------------------------------------
    fn scroll_indicator_drag_1e_vertical() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: percent(1.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..4 {
            tree.create_widget(
                Some(list),
                Style {
                    size: taffy::Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::Solid { color: [1.0; 4] },
            );
        }
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(list), [0.0, 200.0]);
        (tree, list)
    }

    fn scroll_indicator_drag_1e_horizontal() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Row,
                ..Style::default()
            },
            Paint::None,
        );
        let row = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Row,
                size: taffy::Size {
                    width: length(200.0),
                    height: percent(1.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..2 {
            tree.create_widget(
                Some(row),
                Style {
                    size: taffy::Size {
                        width: length(200.0),
                        height: percent(1.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::Solid { color: [1.0; 4] },
            );
        }
        tree.set_scrollable(row, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(row), [200.0, 0.0]);
        (tree, row)
    }

    /// Scroller 200×200 con contenido 500×500: overflow REAL en ambos ejes
    /// (ambos indicadores visibles, pistas recortadas en la esquina).
    fn scroll_indicator_drag_1f_both_axes() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let list = tree.create_widget(
            Some(root),
            Style {
                flex_direction: taffy::FlexDirection::Column,
                size: taffy::Size {
                    width: length(200.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(list),
            Style {
                size: taffy::Size {
                    width: length(500.0),
                    height: length(500.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::Solid { color: [1.0; 4] },
        );
        tree.set_scrollable(list, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(list), [300.0, 300.0]);
        (tree, list)
    }

    fn scroll_indicator_drag_1e_thumb_center(rect: [f32; 4]) -> (f64, f64) {
        (
            f64::from(rect[0] + rect[2] / 2.0),
            f64::from(rect[1] + rect[3] / 2.0),
        )
    }

    #[test]
    fn scroll_indicator_drag_1e_vertical_press_moves_offset_proportionally() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert!(input.indicator_drag.is_some());
        assert_eq!(tree.scroll_indicator_drag, Some((list, 1)));

        let delta = 20.0f64;
        let outcome = feed(&mut input, &mut tree, &cursor_moved(cx, cy + delta));
        let track = 200.0 - 2.0 * crate::tree::SCROLL_INDICATOR_MARGIN;
        let travel = track - thumb[3];
        let expected = (delta as f32 * 200.0 / travel).clamp(0.0, 200.0);
        assert!((tree.scroll_offset(list)[1] - expected).abs() <= 1.0e-3);
        assert!(outcome.repaint);
    }

    #[test]
    fn scroll_indicator_drag_inside_translated_node_uses_visual_position() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (local_cx, local_cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        // Hacia la izquierda: la lista ocupa todo el ancho y un translate
        // positivo dejaría el thumb fuera de la raíz (no clicable, como CSS).
        tree.set_translate(list, [-30.0, 40.0]);
        let cx = local_cx - 30.0;
        let cy = local_cy + 40.0;
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert!(
            input.indicator_drag.is_some(),
            "el press visual sobre el thumb agarra el arrastre"
        );
        assert_eq!(tree.scroll_indicator_drag, Some((list, 1)));

        let delta = 20.0f64;
        let outcome = feed(&mut input, &mut tree, &cursor_moved(cx, cy + delta));
        let track = 200.0 - 2.0 * crate::tree::SCROLL_INDICATOR_MARGIN;
        let travel = track - thumb[3];
        let expected = (delta as f32 * 200.0 / travel).clamp(0.0, 200.0);
        assert!((tree.scroll_offset(list)[1] - expected).abs() <= 1.0e-3);
        assert!(outcome.repaint);
    }

    #[test]
    fn scroll_indicator_drag_1e_does_not_change_editor_focus_or_click() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let clicks = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&clicks);
        tree.set_on_click(
            list,
            Box::new(move |_tree, _id| counter.set(counter.get() + 1)),
        );
        let editor = tree.children(list)[0];
        tree.set_focusable(editor, true);
        tree.set_focus(Some(editor));
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        feed(&mut input, &mut tree, &cursor_moved(cx, cy + 15.0));
        feed(&mut input, &mut tree, &release());
        assert_eq!(tree.focused(), Some(editor), "el foco no cambia");
        assert_eq!(clicks.get(), 0, "el thumb no dispara clicks del contenido");
    }

    #[test]
    fn scroll_indicator_drag_1e_press_outside_thumb_is_normal() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let clicks = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&clicks);
        tree.set_on_click(
            list,
            Box::new(move |_tree, _id| counter.set(counter.get() + 1)),
        );
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(100.0, 150.0));
        feed(&mut input, &mut tree, &press());
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 1, "press fuera del thumb va al contenido");
    }

    #[test]
    fn scroll_indicator_drag_1e_horizontal_press_moves_offset_proportionally() {
        let (mut tree, row) = scroll_indicator_drag_1e_horizontal();
        let thumb = tree.scroll_indicator_thumbs(row)[0].expect("thumb X");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.scroll_indicator_drag, Some((row, 0)));

        let delta = 30.0f64;
        let outcome = feed(&mut input, &mut tree, &cursor_moved(cx + delta, cy));
        let track = 200.0 - 2.0 * crate::tree::SCROLL_INDICATOR_MARGIN;
        let travel = track - thumb[2];
        let expected = (delta as f32 * 200.0 / travel).clamp(0.0, 200.0);
        assert!((tree.scroll_offset(row)[0] - expected).abs() <= 1.0e-3);
        assert!(outcome.repaint);
    }

    #[test]
    fn scroll_indicator_drag_1e_release_ends_and_restores_color() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.scroll_indicator_drag, Some((list, 1)));
        let outcome = feed(&mut input, &mut tree, &release());
        assert_eq!(tree.scroll_indicator_drag, None, "vuelve el color normal");
        assert!(input.indicator_drag.is_none());
        assert!(outcome.repaint);
    }

    #[test]
    fn scroll_indicator_drag_1e_removed_node_ends_without_panic() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        tree.remove(list);
        let outcome = feed(&mut input, &mut tree, &cursor_moved(cx, cy + 10.0));
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        assert!(outcome.repaint);
    }

    #[test]
    fn scroll_indicator_drag_1e_disabled_indicator_press_goes_to_content() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        tree.set_scroll_indicator(list, false);
        let clicks = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&clicks);
        tree.set_on_click(
            list,
            Box::new(move |_tree, _id| counter.set(counter.get() + 1)),
        );
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        feed(&mut input, &mut tree, &release());
        assert_eq!(clicks.get(), 1, "sin indicador el press va al contenido");
    }

    // ------------------------------------------------------------------
    // Cierre 1E: extremos exactos y limpieza del arrastre del indicador.
    // ------------------------------------------------------------------

    /// Arranca un arrastre vertical activo sobre el thumb nativo.
    fn closure_1e_begin_vertical_drag() -> (WidgetTree, WidgetId, f64, f64, InputState) {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert!(input.indicator_drag.is_some(), "arrastre activo");
        (tree, list, cx, cy, input)
    }

    #[test]
    fn scroll_1f_indicator_drag_hv_reaches_exact_ends_each_axis() {
        let reduced = 200.0
            - 2.0 * crate::tree::SCROLL_INDICATOR_MARGIN
            - (crate::tree::SCROLL_INDICATOR_THICKNESS + crate::tree::SCROLL_INDICATOR_MARGIN);

        // Eje Y con ambos indicadores visibles: la pista es la REDUCIDA.
        let (mut tree, list) = scroll_indicator_drag_1f_both_axes();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let track = tree.scroll_indicator_track_len(list, 1).expect("pista Y");
        assert!((track - reduced).abs() <= 1e-4, "pista Y reducida");
        let travel = track - thumb[3];
        assert!(travel > 0.0);
        let max = tree.scroll_max(list)[1];
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.scroll_indicator_drag, Some((list, 1)));
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx, cy + f64::from(travel) * 10.0),
        );
        assert_eq!(tree.scroll_offset(list)[1], max, "Y: max exacto");
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx, cy - f64::from(travel) * 10.0),
        );
        assert_eq!(tree.scroll_offset(list)[1], 0.0, "Y: 0 exacto");
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx, cy + f64::from(travel)),
        );
        assert_eq!(tree.scroll_offset(list)[1], max, "Y: recorrido exacto");

        // Eje X con ambos indicadores visibles: misma longitud reducida.
        let (mut tree, list) = scroll_indicator_drag_1f_both_axes();
        let thumb = tree.scroll_indicator_thumbs(list)[0].expect("thumb X");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let track = tree.scroll_indicator_track_len(list, 0).expect("pista X");
        assert!((track - reduced).abs() <= 1e-4, "pista X reducida");
        let travel = track - thumb[2];
        assert!(travel > 0.0);
        let max = tree.scroll_max(list)[0];
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert_eq!(tree.scroll_indicator_drag, Some((list, 0)));
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx + f64::from(travel) * 10.0, cy),
        );
        assert_eq!(tree.scroll_offset(list)[0], max, "X: max exacto");
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx - f64::from(travel) * 10.0, cy),
        );
        assert_eq!(tree.scroll_offset(list)[0], 0.0, "X: 0 exacto");
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx + f64::from(travel), cy),
        );
        assert_eq!(tree.scroll_offset(list)[0], max, "X: recorrido exacto");
    }

    #[test]
    fn scroll_1f_indicator_hv_corner_hit_test_takes_no_wrong_thumb() {
        let (mut tree, list) = scroll_indicator_drag_1f_both_axes();
        tree.set_scroll_offset(list, [300.0, 300.0]);
        let thumbs = tree.scroll_indicator_thumbs(list);
        let corner = [196.0, 195.0];
        for (axis, thumb) in thumbs.iter().enumerate() {
            let rect = (*thumb).expect("thumb visible");
            assert!(
                !indicator_thumb_hit(rect, axis, corner),
                "eje {axis}: esquina fuera del thumb {rect:?}"
            );
        }
        assert!(
            indicator_drag_target(&tree, list, corner).is_none(),
            "la esquina entre pistas no toma ningún thumb"
        );
    }

    #[test]
    fn closure_1e_indicator_drag_reaches_both_ends() {
        // Vertical: más allá del final, más allá del inicio y recorrido exacto.
        let (mut tree, list, cx, cy, mut input) = closure_1e_begin_vertical_drag();
        let max = tree.scroll_max(list)[1];
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let track = tree.scroll_indicator_track_len(list, 1).expect("pista Y");
        let travel = track - thumb[3];
        assert!(travel > 0.0);

        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx, cy + f64::from(travel) * 10.0),
        );
        assert_eq!(
            tree.scroll_offset(list)[1],
            max,
            "más allá del final ⇒ max exacto"
        );
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx, cy - f64::from(travel) * 10.0),
        );
        assert_eq!(
            tree.scroll_offset(list)[1],
            0.0,
            "más allá del inicio ⇒ 0 exacto"
        );
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx, cy + f64::from(travel)),
        );
        assert_eq!(
            tree.scroll_offset(list)[1],
            max,
            "arrastre igual a la pista − thumb ⇒ max sin overshoot ni déficit"
        );

        // Horizontal: mismo contrato.
        let (mut tree, row) = scroll_indicator_drag_1e_horizontal();
        let max = tree.scroll_max(row)[0];
        let thumb = tree.scroll_indicator_thumbs(row)[0].expect("thumb X");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let track = tree.scroll_indicator_track_len(row, 0).expect("pista X");
        let travel = track - thumb[2];
        assert!(travel > 0.0);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(cx, cy));
        feed(&mut input, &mut tree, &press());
        assert!(input.indicator_drag.is_some());

        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx + f64::from(travel) * 10.0, cy),
        );
        assert_eq!(tree.scroll_offset(row)[0], max, "final X exacto");
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx - f64::from(travel) * 10.0, cy),
        );
        assert_eq!(tree.scroll_offset(row)[0], 0.0, "inicio X exacto");
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(cx + f64::from(travel), cy),
        );
        assert_eq!(
            tree.scroll_offset(row)[0],
            max,
            "recorrido X completo ⇒ max exacto"
        );
    }

    #[test]
    fn closure_1e_indicator_drag_cleanup() {
        // (a) remove del scroller: el siguiente CursorMoved no paniquea.
        let (mut tree, list, cx, cy, mut input) = closure_1e_begin_vertical_drag();
        tree.remove(list);
        let outcome = feed(&mut input, &mut tree, &cursor_moved(cx, cy + 10.0));
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        assert!(outcome.repaint);

        // (b) desconectar (keep-alive) vía set_children del padre.
        let (mut tree, list, cx, cy, mut input) = closure_1e_begin_vertical_drag();
        let root = tree.parent(list).expect("raíz");
        let sibling = tree
            .children(root)
            .iter()
            .copied()
            .find(|id| *id != list)
            .expect("hermano");
        tree.set_children(root, &[sibling]);
        assert!(
            tree.contains(list),
            "el scroller sigue vivo, solo desconectado"
        );
        let outcome = feed(&mut input, &mut tree, &cursor_moved(cx, cy + 10.0));
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        assert!(outcome.repaint);

        // (c) CursorLeft / pérdida de captura del ratón.
        let (mut tree, _list, _cx, _cy, mut input) = closure_1e_begin_vertical_drag();
        let outcome = feed(&mut input, &mut tree, &cursor_left());
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        assert!(outcome.repaint);

        // (d) foco de ventana perdido: App llama cancel_touch_gestures.
        let (mut tree, _list, _cx, _cy, mut input) = closure_1e_begin_vertical_drag();
        let outcome = input.cancel_touch_gestures(&mut tree);
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        assert!(outcome.repaint);

        // (e) Suspended: app.rs usa el MISMO cancel_touch_gestures; además
        // reset() limpia el InputState (no toca el flag del árbol, que no
        // posee: el reset está pensado para reemplazar el árbol entero).
        let (mut tree, _list, _cx, _cy, mut input) = closure_1e_begin_vertical_drag();
        let _ = input.cancel_touch_gestures(&mut tree);
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        let (_tree, _list, _cx, _cy, mut input) = closure_1e_begin_vertical_drag();
        input.reset();
        assert!(input.indicator_drag.is_none(), "reset limpia el InputState");
    }

    // ------------------------------------------------------------------
    // R1/R2: indicador nativo con TOQUE (thumb y carril) y salto de carril
    // con ratón. La geometría se deriva de la MISMA pista del árbol.
    // ------------------------------------------------------------------

    /// Offset que deja el salto de carril con el CENTRO del thumb en `point`.
    fn track_jump_offset(
        tree: &WidgetTree,
        scroller: WidgetId,
        axis: usize,
        point: [f32; 2],
    ) -> f32 {
        let thumb = tree.scroll_indicator_thumbs(scroller)[axis].expect("thumb");
        let track = indicator_track_rect(tree, scroller, axis, thumb).expect("track");
        let track_len = if axis == 0 { track[2] } else { track[3] };
        let thumb_len = if axis == 0 { thumb[2] } else { thumb[3] };
        let travel = track_len - thumb_len;
        let max = tree.scroll_max(scroller)[axis];
        let start = if axis == 0 { track[0] } else { track[1] };
        ((point[axis] - start - thumb_len * 0.5) / travel * max).clamp(0.0, max)
    }

    #[test]
    fn touch_indicator_thumb_drag_moves_offset_without_click_or_fling() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let clicks = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&clicks);
        tree.set_on_click(
            list,
            Box::new(move |_tree, _id| counter.set(counter.get() + 1)),
        );
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (cx, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        let mut input = InputState::new();
        let now = std::time::Instant::now();

        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 11, cx, cy),
            now,
        );
        assert!(input.indicator_drag.is_some(), "el dedo toma el thumb");
        assert_eq!(tree.scroll_offset(list)[1], 0.0);

        let delta = 20.0f32;
        let outcome = feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 11, cx, cy + f64::from(delta)),
            now,
        );
        let track = 200.0 - 2.0 * crate::tree::SCROLL_INDICATOR_MARGIN;
        let travel = track - thumb[3];
        let expected = (delta * 200.0 / travel).clamp(0.0, 200.0);
        assert!((tree.scroll_offset(list)[1] - expected).abs() <= 1.0e-3);
        assert!(outcome.repaint);

        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 11, cx, cy + f64::from(delta)),
            now,
        );
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
        assert!(input.scroll_fling.is_none(), "soltar no arma fling");
        assert_eq!(clicks.get(), 0, "el thumb no dispara click del contenido");
    }

    #[test]
    fn touch_indicator_expanded_zone_grabs_thumb() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let (_, cy) = scroll_indicator_drag_1e_thumb_center(thumb);
        // 8 px a la IZQUIERDA del ancho visible (4 px): fuera del thumb pero
        // dentro de la zona táctil de 24 px.
        let x = f64::from(thumb[0] - 8.0);
        let mut input = InputState::new();
        let now = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 12, x, cy),
            now,
        );
        assert!(
            input.indicator_drag.is_some(),
            "zona ampliada agarra el thumb"
        );
        assert_eq!(tree.scroll_indicator_drag, Some((list, 1)));
    }

    #[test]
    fn touch_indicator_track_tap_jumps_thumb_center_and_drags() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let clicks = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&clicks);
        tree.set_on_click(
            list,
            Box::new(move |_tree, _id| counter.set(counter.get() + 1)),
        );
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let track = indicator_track_rect(&tree, list, 1, thumb).expect("track");
        let x = f64::from(track[0] + track[2] * 0.5);
        let point = [0.0f32, track[1] + track[3] * 0.75];
        let expected = track_jump_offset(&tree, list, 1, point);
        let mut input = InputState::new();
        let now = std::time::Instant::now();

        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 13, x, f64::from(point[1])),
            now,
        );
        assert!(input.indicator_drag.is_some(), "el carril inicia arrastre");
        assert!(
            (tree.scroll_offset(list)[1] - expected).abs() <= 1.0e-3,
            "el centro del thumb salta al punto tocado"
        );

        let delta = 10.0f32;
        let moved = [0.0, point[1] + delta];
        let track_len = track[3];
        let travel = track_len - thumb[3];
        let expected_after = (expected + delta * 200.0 / travel).clamp(0.0, 200.0);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 13, x, f64::from(moved[1])),
            now,
        );
        assert!((tree.scroll_offset(list)[1] - expected_after).abs() <= 1.0e-3);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 13, x, f64::from(moved[1])),
            now,
        );
        assert!(input.indicator_drag.is_none());
        assert!(input.scroll_fling.is_none(), "el carril no arma fling");
        assert_eq!(clicks.get(), 0, "el carril no dispara click del contenido");
    }

    #[test]
    fn mouse_indicator_track_press_jumps_and_drags() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let thumb = tree.scroll_indicator_thumbs(list)[1].expect("thumb Y");
        let track = indicator_track_rect(&tree, list, 1, thumb).expect("track");
        let x = f64::from(track[0] + track[2] * 0.5);
        let point = [0.0f32, track[1] + track[3] * 0.75];
        let expected = track_jump_offset(&tree, list, 1, point);
        let mut input = InputState::new();
        feed(&mut input, &mut tree, &cursor_moved(x, f64::from(point[1])));
        feed(&mut input, &mut tree, &press());
        assert!(input.indicator_drag.is_some(), "press en carril arrastra");
        assert!((tree.scroll_offset(list)[1] - expected).abs() <= 1.0e-3);

        let delta = 10.0f32;
        let travel = track[3] - thumb[3];
        let expected_after = (expected + delta * 200.0 / travel).clamp(0.0, 200.0);
        feed(
            &mut input,
            &mut tree,
            &cursor_moved(x, f64::from(point[1] + delta)),
        );
        assert!((tree.scroll_offset(list)[1] - expected_after).abs() <= 1.0e-3);
        feed(&mut input, &mut tree, &release());
        assert!(input.indicator_drag.is_none());
        assert_eq!(tree.scroll_indicator_drag, None);
    }

    #[test]
    fn touch_indicator_horizontal_track_tap_jumps_and_drags() {
        let (mut tree, row) = scroll_indicator_drag_1e_horizontal();
        let thumb = tree.scroll_indicator_thumbs(row)[0].expect("thumb X");
        let track = indicator_track_rect(&tree, row, 0, thumb).expect("track");
        let y = f64::from(track[1] + track[3] * 0.5);
        let point = [track[0] + track[2] * 0.75, 0.0];
        let expected = track_jump_offset(&tree, row, 0, point);
        let mut input = InputState::new();
        let now = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 14, f64::from(point[0]), y),
            now,
        );
        assert!(input.indicator_drag.is_some());
        assert!((tree.scroll_offset(row)[0] - expected).abs() <= 1.0e-3);
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 14, f64::from(point[0]), y),
            now,
        );
        assert!(input.indicator_drag.is_none());
    }

    #[test]
    fn touch_outside_indicator_still_pans_content() {
        let (mut tree, list) = scroll_indicator_drag_1e_vertical();
        let mut input = InputState::new();
        let now = std::time::Instant::now();
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 15, 100.0, 150.0),
            now,
        );
        assert!(input.indicator_drag.is_none());
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Moved, 15, 100.0, 120.0),
            now,
        );
        assert!(
            (tree.scroll_offset(list)[1] - 30.0).abs() <= 1.0e-3,
            "fuera de la barra el gesto sigue siendo pan"
        );
        assert!(input.indicator_drag.is_none());
    }

    #[test]
    fn touch_indicator_absent_when_content_fits() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: taffy::FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(scroller),
            Style {
                size: taffy::Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::Solid { color: [1.0; 4] },
        );
        tree.set_scrollable(scroller, true);
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(tree.scroll_max(scroller), [0.0, 0.0]);
        assert_eq!(tree.scroll_indicator_thumbs(scroller), [None, None]);
        let clicks = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&clicks);
        tree.set_on_click(
            scroller,
            Box::new(move |_tree, _id| counter.set(counter.get() + 1)),
        );
        let mut input = InputState::new();
        let now = std::time::Instant::now();
        // Punto donde estaría la barra si hubiera overflow, dentro del scroller.
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Started, 16, 98.0, 25.0),
            now,
        );
        assert!(
            input.indicator_drag.is_none(),
            "sin desborde no hay indicador"
        );
        feed_at(
            &mut input,
            &mut tree,
            &touch(TouchPhase::Ended, 16, 98.0, 25.0),
            now,
        );
        assert_eq!(tree.scroll_offset(scroller), [0.0, 0.0]);
        assert_eq!(clicks.get(), 1, "el gesto sigue siendo un tap normal");
    }
}
