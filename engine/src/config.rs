//! Configuración de arranque del motor.

use std::fmt;

use crate::color::srgb_rgba_from_hex;
use crate::render_stats::FrameReport;
use crate::semantics::SemanticsHandle;
use crate::system_bar::SystemBarStyle;
use crate::tree::WidgetTree;

/// Closure que construye la UI inicial sobre el [`WidgetTree`] del motor.
///
/// El motor lo ejecuta **UNA vez** (dentro del event loop, antes del primer
/// frame) con un árbol vacío; a partir de ahí el árbol es retained: la app
/// muta widgets y el motor re-computa layout/escena cuando toca (ver
/// [`crate::tree::WidgetTree::needs_layout`]).
///
/// Es `FnOnce` porque el builder se consume (las apps suelen mover datos de
/// estado inicial hacia dentro); las mutaciones posteriores de la UI llegarán
/// en la Fase 4 vía el input/eventos del motor.
pub type UiBuilder = Box<dyn FnOnce(&mut WidgetTree)>;

/// Info de un frame de animación, pasada al [`FrameHandler`] en cada redraw
/// encadenado.
///
/// Los tiempos los mide el motor con `std::time::Instant` (uno tomado al
/// arrancar la app y otro en cada frame), así que `dt` y `elapsed` son
/// independientes del backend de ventana y del refresco del monitor.
///
/// Además de los tiempos, cada frame trae la viewport lógica actual (ver
/// [`FrameInfo::viewport`]), los insets de safe area (ver
/// [`FrameInfo::safe_area`]) y el alto del teclado virtual (ver
/// [`FrameInfo::keyboard_inset`]), actualizados antes de cada invocación: es la
/// vía para que la app reaccione a resize/rotación y esquive cutouts o barras
/// del sistema sin un callback dedicado.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameInfo {
    /// Segundos desde el frame anterior (`0.0` en el primero). Medido con
    /// `Instant` del engine.
    pub dt: f32,
    /// Segundos desde el arranque de la app.
    pub elapsed: f32,
    /// Número de frame desde el arranque (0-based).
    pub frame: u64,
    /// Tamaño lógico de la viewport en px `[ancho, alto]` (físico ÷ scale factor).
    /// Se actualiza en cada frame antes de invocar el handler: con esto la app
    /// puede reaccionar a resize/rotación (ej: alternar flex_direction por aspecto).
    pub viewport: [f32; 2],
    /// Safe area insets en px LÓGICOS `[left, top, right, bottom]`: las zonas
    /// (cutout de cámara, barras del sistema/gestos) donde la UI no debe dibujar
    /// contenido. Cero en desktop; en Android lo alimenta el lector JNI y se
    /// refresca en resize/resume/focus. Sigue siendo INFORMATIVO, pero desde la
    /// política Android por defecto ([`AndroidWindowPolicy::SafeArea`]) el
    /// motor ya lo aplica como padding de CONTENIDO de la raíz (la raíz sigue
    /// llenando la viewport y su fondo puede ser *full-bleed*). Una app que
    /// quiera gestionar el safe area a mano debe seleccionar
    /// [`AndroidWindowPolicy::EdgeToEdge`] para no duplicar márgenes.
    pub safe_area: [f32; 4],
    /// Alto del teclado virtual (IME) en px LÓGICOS, **INDEPENDIENTE** de
    /// [`FrameInfo::safe_area`] (0 en desktop y en Android API < 30).
    ///
    /// El IME NO se suma a la safe area. En Android, la evitación automática
    /// del motor combina este valor con `safe_area.bottom` por `max` para el
    /// padding EFECTIVO de la raíz y, solo mientras este valor sea `> 0`,
    /// programa un revelado one-shot del foco; `FrameInfo::viewport` y la
    /// propia `safe_area` no se mutan. La app puede desactivar esa evitación
    /// con [`crate::tree::WidgetTree::set_ime_auto_avoidance`]`(false)` si ya
    /// reserva espacio por su cuenta (p. ej. `ui::ime::KeyboardAvoidance`, que
    /// lo hace automáticamente) o si depende de
    /// `adjustResize`/`ViewportResize`. Lo alimenta
    /// [`crate::safe_area::SafeAreaStore::keyboard_inset`] en el poll de
    /// insets de Android; en desktop viaja siempre a `0.0`.
    pub keyboard_inset: f32,
}

/// Handler por frame: se invoca en cada redraw mientras la app quiera animar.
///
/// Devuelve `true` para seguir animando (el engine encadena `request_redraw`
/// y vuelve a invocar en el próximo frame) o `false` para detener (el loop
/// vuelve a `ControlFlow::Wait` hasta el próximo evento externo).
///
/// En Android la cadena se detiene mientras no hay superficie (segundo plano y
/// el tramo de la reanudación en que la ventana nativa aún no existe) y sigue
/// sola al volver: la app no tiene que hacer nada.
///
/// Recibe el [`WidgetTree`] retenido mutable, así que la app puede mutar
/// widgets (marcando `needs_layout` donde toque) y el motor re-computa
/// layout/escena en ese mismo frame.
///
/// El [`FrameInfo`] que acompaña cada invocación trae los tiempos (`dt`,
/// `elapsed`, `frame`), la viewport lógica actual (`FrameInfo::viewport`) y los
/// insets de safe area (`FrameInfo::safe_area`), ya actualizados al tamaño del
/// frame en curso.
pub type FrameHandler = Box<dyn FnMut(&mut crate::tree::WidgetTree, FrameInfo) -> bool>;

/// Callback liviano al entrar o reingresar en foreground.
///
/// Corre en el hilo del event loop, después de construir la UI inicial. No
/// debe realizar escaneos ni I/O bloqueante; en Android se invoca otra vez al
/// volver de una Activity de sistema.
pub type ResumeHandler = Box<dyn FnMut()>;

/// Observer de diagnóstico por frame (F02): recibe un [`FrameReport`] por cada
/// intento de frame VÁLIDO, en el hilo UI.
///
/// # Contrato
///
/// * Se instala con [`crate::run_with_observer`] o
///   [`RuntimeOptions::with_observer`] (no es un campo de [`EngineConfig`]:
///   `run` clásico no cambia).
/// * Se invoca UNA vez tras cada intento válido, tanto si presentó como si se
///   saltó (timeout/ocluido/outdated). Los errores de render (fatales o
///   recuperados con recreación) NO se reportan.
/// * Corre antes de [`EngineConfig::on_frame`], en el mismo hilo UI, y solo
///   recibe el [`FrameReport`]: no obtiene el [`WidgetTree`] ni la ventana.
/// * Al ejecutarse en el hilo UI dentro del frame, el trabajo pesado del
///   callback retrasa el propio loop; el motor no lo mueve a otro hilo.
/// * Un panic del observer no se captura: mismo contrato que [`FrameHandler`].
///
/// [`WidgetTree`]: crate::tree::WidgetTree
pub type FrameObserver = Box<dyn FnMut(FrameReport)>;

/// Política de ventana y contenido en Android.
///
/// El motor configura SIEMPRE la ventana Android como *edge-to-edge*
/// determinista (barras del sistema visibles, sin modo inmersivo): limpia el
/// flag `FULLSCREEN` de la ventana y, en el hilo Java, pide
/// `Window.setDecorFitsSystemWindows(false)` en API 30+ o los flags de layout
/// estables en API 26–29. Así el sistema NO reserva espacio por su cuenta y el
/// motor puede decidir de forma única quién aplica los márgenes de la *safe
/// area* — evitando la doble reserva (sistema + padding de la app).
///
/// Esta política decide qué hace el motor con esos insets en el layout de la
/// raíz:
///
/// * [`AndroidWindowPolicy::SafeArea`] (por defecto): las barras siguen
///   visibles y el CONTENIDO empieza debajo de ellas. El motor aplica
///   `FrameInfo::safe_area` como padding de contenido de la raíz (la raíz
///   sigue llenando la viewport y su fondo puede ser *full-bleed*). Es el
///   comportamiento seguro para apps que no gestionan insets a mano.
/// * [`AndroidWindowPolicy::EdgeToEdge`]: las barras siguen visibles pero el
///   contenido puede dibujarse DETRÁS de ellas (sin márgenes automáticos). El
///   motor no añade padding de raíz; la app decide si pinta *full-bleed* o si
///   aplica `FrameInfo::safe_area` por su cuenta.
///
/// El teclado virtual (IME) NO forma parte de esta política: su canal
/// [`FrameInfo::keyboard_inset`] sigue siendo independiente del padding de safe
/// area. La evitación automática (activada por defecto en Android) aplica el
/// bottom efectivo `base + max(safe_bottom, keyboard)` a la raíz y, solo con
/// `keyboard_inset > 0`, un revelado one-shot del foco; la app puede tomar el
/// control con [`crate::tree::WidgetTree::set_ime_auto_avoidance`]`(false)` y
/// usar su propio helper (obligatorio para inset manual o
/// `adjustResize`/`ViewportResize`). `FrameInfo::viewport` no se muta.
///
/// # Consumidores con safe area manual
///
/// Antes de esta política, las apps Android aplicaban `FrameInfo::safe_area`
/// a mano (padding/margins propios) mientras el sistema también reservaba las
/// barras. Con el nuevo comportamiento por defecto esa suma se duplicaría:
///
/// * retira el padding/margins manuales de safe area y deja que el motor
///   aplique [`AndroidWindowPolicy::SafeArea`], o
/// * selecciona [`AndroidWindowPolicy::EdgeToEdge`] para conservar el control
///   manual (el motor no añadirá márgenes de raíz).
///
/// `FrameInfo::safe_area` sigue siendo informativo en ambos casos (y es cero
/// en desktop, donde esta política no tiene efecto).
///
/// # Integración con el framework de componentes
///
/// `ui` v1 consume `WidgetTree::root_content_insets()` (solo insets SISTEMA,
/// sin padding de usuario): los overlays anclados derivan `safe_bounds =
/// viewport − insets` para FLIP/CLAMP, manteniendo el layout/asentado y las
/// coordenadas sobre la viewport FULL; el `Dialog` del crate `ui` aplica los
/// insets como padding de su capa modal, de modo que el scrim sigue
/// full-viewport y el panel se centra/confina al rect seguro al montar.
///
/// Limitaciones explícitas de esta integración v1: `Dialog` no tiene un hook
/// de frame por-control, así que un cambio de insets con el diálogo abierto
/// (rotación/resize o setup Android tardío) requiere cerrar/reabrir para
/// re-aplicarlos; las capas root propias y portales no auditados en esta ola
/// deben revisar su convención de padding. Las apps que aplicaban
/// `FrameInfo::safe_area` a mano deben retirar ese padding manual o usar
/// `EdgeToEdge` para no duplicar márgenes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AndroidWindowPolicy {
    /// Barras visibles y contenido con márgenes de safe area (por defecto).
    #[default]
    SafeArea,
    /// Barras visibles y contenido a pantalla completa, sin márgenes
    /// automáticos (la app decide cómo usar `FrameInfo::safe_area`).
    EdgeToEdge,
}

/// Opciones opt-in del arranque del motor.
///
/// Agrupa los canales que NO forman parte de [`EngineConfig`] (cuya API y
/// semántica se mantienen intactas): el observer de diagnóstico F02, el handle
/// de semántica de accesibilidad y la política de ventana Android. Se pasan a
/// [`crate::run_with_options`] o, en Android, a `run_android_with_options`;
/// [`crate::run`] usa [`RuntimeOptions::default`] y
/// [`crate::run_with_observer`] añade solo el observer.
///
/// # Privacidad y coste
///
/// Los campos son privados: se construyen con los builders
/// [`Self::with_observer`] / [`Self::with_semantics`] /
/// [`Self::with_android_window_policy`] y el motor los consume al construir el
/// estado interno. Sin observer no se toman relojes ni snapshots (mismo coste
/// que [`crate::run`] clásico). Sin handle semántico se conserva el fallback
/// de accesibilidad ya documentado (árbol raíz vacío). La política Android no
/// tiene coste en desktop: se acepta y se ignora.
///
/// # Plataformas
///
/// El handle semántico alimenta la proyección de macOS (AccessKit/VoiceOver).
/// En el resto de hosts se acepta y se descarta: esta ola NO declara
/// accesibilidad en adaptadores que no la implementan. `run_android` mantiene
/// su firma clásica y delega en `run_android_with_options` con
/// [`RuntimeOptions::default`].
#[derive(Default)]
pub struct RuntimeOptions {
    #[cfg(windows)]
    pub(crate) on_window: Option<WindowCallback>,
    observer: Option<FrameObserver>,
    semantics: Option<SemanticsHandle>,
    android_window_policy: AndroidWindowPolicy,
}

#[cfg(windows)]
pub(crate) type WindowCallback = Box<dyn FnOnce(&winit::window::Window)>;

impl RuntimeOptions {
    /// Entrega la ventana nativa en el hilo de UI tras inicializar el renderer.
    /// El callback puede consultar HasWindowHandle sin buscar la ventana por título.
    #[cfg(windows)]
    #[must_use]
    pub fn with_window(mut self, callback: impl FnOnce(&winit::window::Window) + 'static) -> Self {
        self.on_window = Some(Box::new(callback));
        self
    }

    /// Builder: instala el observer de diagnóstico por frame.
    ///
    /// Mismo contrato y coste que [`crate::run_with_observer`]: timings CPU y
    /// snapshot de recursos solo con observer. Compone con
    /// [`Self::with_semantics`] sin overhead adicional cuando el handle es
    /// `None`.
    #[must_use]
    pub fn with_observer(mut self, observer: FrameObserver) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Builder: comparte el [`SemanticsHandle`] con la proyección de
    /// accesibilidad de macOS.
    ///
    /// El handle (y sus clones) apunta a UN único [`crate::semantics::SemanticStore`]
    /// del hilo UI. El motor no lo muta ni lo copia: lo consulta al servir
    /// `InitialTreeRequested`, de modo que las escrituras de la app se ven sin
    /// reinstalar nada.
    #[must_use]
    pub fn with_semantics(mut self, semantics: SemanticsHandle) -> Self {
        self.semantics = Some(semantics);
        self
    }

    /// Builder: selecciona la política de ventana/contenido Android.
    ///
    /// El valor por defecto es [`AndroidWindowPolicy::SafeArea`] (barras
    /// visibles y contenido con márgenes de safe area). Usa
    /// [`AndroidWindowPolicy::EdgeToEdge`] si la app quiere dibujar detrás de
    /// las barras y gestionar `FrameInfo::safe_area` por su cuenta. En
    /// desktop la política se acepta y se ignora (macOS no cambia).
    ///
    /// ```
    /// use engine::{AndroidWindowPolicy, RuntimeOptions};
    /// let _options = RuntimeOptions::default()
    ///     .with_android_window_policy(AndroidWindowPolicy::EdgeToEdge);
    /// ```
    #[must_use]
    pub fn with_android_window_policy(mut self, policy: AndroidWindowPolicy) -> Self {
        self.android_window_policy = policy;
        self
    }

    /// Política Android vigente (por defecto [`AndroidWindowPolicy::SafeArea`]).
    #[must_use]
    pub(crate) fn android_window_policy(&self) -> AndroidWindowPolicy {
        self.android_window_policy
    }

    /// ¿No se instaló ningún canal opt-in?
    ///
    /// El arranque lo usa para conservar el constructor legacy `App` (privado)
    /// sin ramas adicionales en el estado interno: sin canales, el camino es
    /// idéntico a [`Self::default`]. Una política Android distinta de la de
    /// por defecto cuenta como canal configurado.
    pub(crate) fn is_empty(&self) -> bool {
        self.observer.is_none()
            && self.semantics.is_none()
            && self.android_window_policy == AndroidWindowPolicy::default()
    }

    /// Extrae el observer para que viva en el estado interno del motor.
    pub(crate) fn take_observer(&mut self) -> Option<FrameObserver> {
        self.observer.take()
    }

    /// Extrae el handle semántico para el estado interno del motor.
    pub(crate) fn take_semantics(&mut self) -> Option<SemanticsHandle> {
        self.semantics.take()
    }
}

/// Handler de la fase POST-LAYOUT (B0-M03): corre ENTRE `compute_layout` y
/// `build_scene`, con la geometría del frame ya calculada.
///
/// Recibe el [`WidgetTree`] retenido mutable y la viewport LÓGICA del frame
/// como `[ancho, alto]` — el MISMO par `width`/`height` con el que el motor
/// acaba de computar el layout (px lógicos, no físicos): dentro del handler,
/// `tree.layout(id)` devuelve posiciones/tamaños FRESCOS de este frame.
///
/// # Contrato (estrategia acotada, sin ciclos de layout)
///
/// * Se invoca SOLO en frames en los que el layout corrió de verdad (ver la
///   política en el engine: `should_run_post_layout`). En un frame que solo
///   re-empaqueta escena (paint/scroll) NO se invoca: no hay geometría nueva
///   que consultar.
/// * Corre ANTES de `build_scene`: las mutaciones que el handler haga se
///   empaquetan en la escena de ESTE MISMO frame.
/// * En Android, la evitación automática del IME ejecuta su revelado one-shot
///   DESPUÉS de los hooks por widget y ANTES de este handler: si la app quiere
///   sobrescribir el scroll, puede hacerlo aquí (paint-only). Para tomar el
///   control completo del espaciado, usa
///   [`WidgetTree::set_ime_auto_avoidance`]`(false)`.
/// * **Mutaciones recomendadas: paint-only** — [`WidgetTree::set_paint`] con
///   cambio de color/radio/handle, [`WidgetTree::set_scroll_offset`] y
///   cualquier otra que solo suba `paint_dirty`. Esas se reflejan ya en la
///   escena del frame (ver [`WidgetTree::needs_scene`]).
/// * Una mutación que suba `layout_dirty` (estilo/estructura/medida) NO
///   re-entra en layout dentro del frame: se re-procesa en el SIGUIENTE
///   frame. Es la estrategia acotada que evita ciclos layout→hook→layout.
///   Por eso los overlays deben posicionarse con mecanismos paint-only
///   cuando sea posible.
/// * Un panic del handler no se captura: es el contrato del engine (igual
///   que [`FrameHandler`]).
///
/// El `Box<dyn …>` (y no un genérico) mantiene [`EngineConfig`] no genérica,
/// igual que [`EngineConfig::on_frame`].
pub type PostLayoutHandler = Box<dyn FnMut(&mut WidgetTree, [f32; 2])>;

/// Evento IME **neutralizado** del engine (independiente de `winit`).
///
/// Es el tipo que viaja al [`ImeHandler`]: el motor traduce
/// `WindowEvent::Ime` de winit (`ImeEvent::from`) y el consumidor no toca
/// tipos de la plataforma. Refleja 1:1 los cuatro mensajes de winit 0.30.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeEvent {
    /// El sistema habilitó el IME para la ventana (`Ime::Enabled`).
    Enabled,
    /// Composición en curso: texto preedit y rango de cursor en bytes
    /// (`Ime::Preedit`). NO es texto confirmado.
    Preedit {
        /// Texto en composición.
        text: String,
        /// Rango `(inicio, fin)` en bytes dentro de `text`, tal cual lo
        /// reporta la plataforma.
        cursor: Option<(usize, usize)>,
    },
    /// Texto confirmado: se inserta en el widget enfocado (`Ime::Commit`).
    Commit(String),
    /// El sistema deshabilitó el IME (`Ime::Disabled`).
    Disabled,
}

impl From<winit::event::Ime> for ImeEvent {
    fn from(ime: winit::event::Ime) -> Self {
        match ime {
            winit::event::Ime::Enabled => Self::Enabled,
            winit::event::Ime::Preedit(text, cursor) => Self::Preedit { text, cursor },
            winit::event::Ime::Commit(text) => Self::Commit(text),
            winit::event::Ime::Disabled => Self::Disabled,
        }
    }
}

/// Handler de eventos IME de la ventana (**modo manual**, opción avanzada).
///
/// # Dos modos
///
/// * **Automático (recomendado, por defecto)**: sin handler
///   ([`EngineConfig::on_ime`] `== None`) el motor entrega cada evento al
///   árbol con [`WidgetTree::dispatch_ime`]. El árbol lo enruta al editor
///   enfocado con receptor IME ([`WidgetTree::set_ime_receiver`], que ya
///   instalan [`TextField`](crate::text_field::TextField) y
///   [`TextArea`](crate::text_area::TextArea)) y descarta los `Preedit`/
///   `Commit` tardíos de un dueño anterior. La app no instala nada.
/// * **Manual (opción avanzada)**: con [`EngineConfig::with_ime_handler`] el
///   motor **NO** llama a `dispatch_ime`; solo invoca este handler con el
///   árbol y el evento neutralizado. Es el contrato histórico y se conserva
///   para apps que enrutaban a mano; no se combina con el automático para no
///   aplicar un `Commit` dos veces.
///
/// # Migración desde el modo manual
///
/// Si el handler solo reenviaba el evento al campo enfocado, basta con
/// **quitarlo**: los campos ya registran su receptor y el motor enruta solo.
///
/// ```
/// use engine::EngineConfig;
/// use engine::config::ImeEvent;
///
/// // Antes (manual): el handler reenviaba a `TextField::handle_ime_event`.
/// let cfg = EngineConfig::default()
///     .with_ime_handler(Box::new(|_tree, _event: &ImeEvent| {}));
/// assert!(cfg.on_ime.is_some());
///
/// // Después (automático): sin handler, el motor despacha al editor enfocado.
/// let cfg = EngineConfig::default();
/// assert!(cfg.on_ime.is_none());
/// ```
///
/// # Modo manual (pegamento propio)
///
/// El handler recibe el árbol mutable y decide a qué widget entregar el
/// evento (normalmente el enfocado). Pegamento histórico con el campo de
/// texto del engine:
///
/// ```
/// use std::cell::RefCell;
/// use std::rc::Rc;
/// use engine::{EngineConfig, WidgetTree};
/// use engine::config::ImeEvent;
///
/// // `field: engine::text_field::TextField` creado por la app sobre el árbol.
/// let field = Rc::new(RefCell::new(None::<engine::text_field::TextField>));
/// let f = Rc::clone(&field);
/// let cfg = EngineConfig::default().with_ime_handler(Box::new(
///     move |tree: &mut WidgetTree, event: &ImeEvent| {
///         if let Some(field) = f.borrow().as_ref() {
///             // El campo comprueba internamente que tiene el foco.
///             field.handle_ime_event(tree, event);
///         }
///     },
/// ));
/// assert!(cfg.on_ime.is_some());
/// ```
///
/// [`TextField::handle_ime_event`](crate::text_field::TextField::handle_ime_event)
/// aplica `Preedit`/`Commit`/`Disabled` al [`crate::text_edit::TextEditState`]
/// del campo y sincroniza las visuales (el preedit queda fuera del texto:
/// v1 no pinta subrayado, ver el contrato de
/// [`crate::text_edit::Preedit`]).
pub type ImeHandler = Box<dyn FnMut(&mut WidgetTree, &ImeEvent)>;

/// Configuración con la que arranca el motor.
///
/// Es deliberadamente mínima; crece por fases (tamaño inicial, límites del
/// device, tema visual, etc.).
///
/// No implementa `Clone`/`PartialEq` (el builder es `FnOnce` y el handler
/// por frame es `FnMut`: closures no clonables) y su `Debug` omite los
/// cuerpos de las closures (solo se reporta su presencia).
pub struct EngineConfig {
    /// Título de la ventana.
    pub title: String,
    /// Color de fondo de la superficie, en componentes RGBA **sRGB**
    /// `0.0..=1.0`: los mismos valores que se obtienen de un hex
    /// (`#1a1a2e` → `[0.102, 0.102, 0.180, 1.0]`). Usa
    /// [`crate::color::srgb_rgba_from_hex`] para decodificar un `0xRRGGBB`.
    ///
    /// El motor convierte el color a lineal antes del render pass cuando la
    /// superficie usa un formato `*Srgb` (ver [`crate::renderer`] y
    /// [`crate::color`]), de modo que lo que se pide en hex es exactamente lo
    /// que sale por pantalla — sin doble corrección gamma.
    pub clear_color: [f32; 4],
    /// Contraste de los íconos de las barras de estado/navegación Android.
    ///
    /// Por defecto [`SystemBarStyle::Auto`]: el motor deriva íconos oscuros
    /// para fondos claros e íconos claros para fondos oscuros a partir de la
    /// luminancia relativa de [`EngineConfig::clear_color`]. Fuera de Android
    /// no tiene efecto. En ejecución puede cambiarse con
    /// [`crate::set_system_bar_style`].
    pub system_bar_style: SystemBarStyle,
    /// Política Android opcional para el arranque clásico `run_android`.
    /// `None` conserva la política seleccionada por `RuntimeOptions`.
    pub android_window_policy: Option<AndroidWindowPolicy>,
    /// Constructor de la UI inicial (Fase 2): recibe el [`WidgetTree`] vacío
    /// y añade los widgets con `create_widget` estilizados con flexbox
    /// (`taffy::Style`). `None` = ventana vacía (solo el clear color).
    ///
    /// La raíz creada con `create_widget(None, …)` SIEMPRE llena la viewport
    /// (el motor normaliza su tamaño a `100%/100%`); el re-layout en resize
    /// es automático. Ver [`crate::tree`] para las convenciones (unidades
    /// lógicas, semántica de `Paint`).
    ///
    /// El motor la consume exactamente una vez: `run` la extrae (`take`) al
    /// crear la ventana, así que una `EngineConfig` usada queda con `None`.
    pub build_ui: Option<UiBuilder>,
    /// Callback por frame de animación. Si está presente, el engine hace un
    /// kick inicial de redraw y mientras el handler devuelva `true` mantiene
    /// el loop en modo animación (redraw continuo). `None` = solo redraw por
    /// eventos (comportamiento clásico).
    ///
    /// Cada invocación recibe un [`FrameInfo`] con los tiempos del frame, la
    /// viewport lógica actual (`FrameInfo::viewport`) y los insets de safe area
    /// (`FrameInfo::safe_area`), de modo que la app puede reaccionar a
    /// resize/rotación desde el propio handler.
    pub on_frame: Option<FrameHandler>,
    /// Callback liviano que se ejecuta tras cada entrada/reentrada en
    /// foreground. En la primera llamada la UI ya está montada; en Android
    /// sirve, por ejemplo, para volver a comprobar un permiso tras Ajustes.
    /// Delega el trabajo pesado a workers.
    pub on_resume: Option<ResumeHandler>,
    /// Fase POST-LAYOUT (B0-M03): callback que corre tras `compute_layout` y
    /// antes de `build_scene`, con la geometría del frame ya fresca.
    ///
    /// Es el punto donde la app (p. ej. el crate `ui` para overlays anclados,
    /// FASE B/M-07) consulta posiciones recién calculadas y ajusta el árbol
    /// antes de presentar — sin esperar al frame siguiente. Ver el contrato
    /// completo en [`PostLayoutHandler`]: mutaciones paint-only se reflejan
    /// ya en la escena de este frame; las que dirtyan layout se re-procesan
    /// en el siguiente (estrategia acotada, sin ciclos).
    ///
    /// Se invoca solo en los frames en que el layout corrió. `None` = no-op
    /// (comportamiento clásico bit-idéntico).
    pub on_post_layout: Option<PostLayoutHandler>,
    /// Handler de eventos IME (composición/commit del teclado virtual y de los
    /// métodos de entrada de escritorio).
    ///
    /// * `None` (recomendado): el motor enruta **automáticamente** cada
    ///   `WindowEvent::Ime` con [`WidgetTree::dispatch_ime`], que lo entrega
    ///   al editor enfocado con receptor IME y descarta commits tardíos.
    /// * `Some` (**modo manual**, opción avanzada): el motor llama SOLO a este
    ///   handler con el árbol mutable y el evento neutralizado ([`ImeEvent`]);
    ///   **no** llama a `dispatch_ime` (evita aplicar el commit dos veces). El
    ///   llamador decide a qué widget entregarlo — ver [`ImeHandler`] y su
    ///   guía de migración.
    pub on_ime: Option<ImeHandler>,
    /// Handle semántico compartido con el framework de UI. Cuando está
    /// presente, el runner mantiene y publica la proyección automáticamente.
    pub semantics: Option<SemanticsHandle>,
}

impl EngineConfig {
    /// ¿Es esta configuración válida para arrancar el motor?
    ///
    /// Las componentes del clear color deben estar en `0.0..=1.0`. Las
    /// componentes de los rects que la UI emita se normalizan al empaquetar
    /// (clamp de alpha y radio), así que no participan en la validación.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.clear_color.iter().all(|c| (0.0..=1.0).contains(c))
    }

    /// Builder: instala el handler por frame de animación (ver
    /// [`EngineConfig::on_frame`]). Cada invocación del handler recibe un
    /// [`FrameInfo`] con los tiempos del frame, la viewport lógica actual y los
    /// insets de safe area.
    ///
    /// ```
    /// let cfg = engine::EngineConfig::default()
    ///     .with_frame(Box::new(|_tree, _info| false));
    /// assert!(cfg.on_frame.is_some());
    /// ```
    #[must_use]
    pub fn with_frame(mut self, handler: FrameHandler) -> Self {
        self.on_frame = Some(handler);
        self
    }

    /// Builder: instala el callback liviano para cada entrada/reentrada en
    /// foreground. Corre después del montaje inicial y en el hilo UI.
    #[must_use]
    pub fn with_resume(mut self, handler: ResumeHandler) -> Self {
        self.on_resume = Some(handler);
        self
    }

    /// Builder: instala el handler de la fase POST-LAYOUT (ver
    /// [`EngineConfig::on_post_layout`] y el contrato de
    /// [`PostLayoutHandler`]).
    ///
    /// El motor lo invoca tras `compute_layout` y antes de `build_scene`,
    /// solo en frames con layout fresco. Prefiere mutaciones paint-only
    /// dentro del handler ([`WidgetTree::set_paint`],
    /// [`WidgetTree::set_scroll_offset`]): se ven en la escena de este mismo
    /// frame. Las que dirtyan layout se re-procesan al siguiente.
    ///
    /// ```
    /// let cfg = engine::EngineConfig::default()
    ///     .with_post_layout(Box::new(|_tree, _viewport| {}));
    /// assert!(cfg.on_post_layout.is_some());
    /// ```
    #[must_use]
    pub fn with_post_layout(mut self, handler: PostLayoutHandler) -> Self {
        self.on_post_layout = Some(handler);
        self
    }

    /// Builder: fija el contraste de los íconos de las barras del sistema
    /// Android (ver [`EngineConfig::system_bar_style`]).
    ///
    /// ```
    /// use engine::{EngineConfig, SystemBarStyle};
    /// let cfg = EngineConfig::default()
    ///     .with_system_bar_style(SystemBarStyle::DarkContent);
    /// assert_eq!(cfg.system_bar_style, SystemBarStyle::DarkContent);
    /// ```
    #[must_use]
    pub fn with_system_bar_style(mut self, style: SystemBarStyle) -> Self {
        self.system_bar_style = style;
        self
    }

    /// Builder: instala el handler de eventos IME en **modo manual** (opción
    /// avanzada; ver [`EngineConfig::on_ime`] e [`ImeHandler`]).
    ///
    /// Con handler instalado el motor invoca SOLO este handler en cada
    /// `WindowEvent::Ime` y **no** enruta con [`WidgetTree::dispatch_ime`]: la
    /// app es responsable de entregar el evento al widget correcto (p. ej.
    /// [`TextField::handle_ime_event`](crate::text_field::TextField::handle_ime_event)).
    /// Sin handler, el enrutado automático al editor enfocado es el
    /// comportamiento por defecto. Si el handler solo reenviaba al campo,
    /// elimínalo para pasar al modo automático.
    ///
    /// ```
    /// use engine::config::ImeEvent;
    /// let cfg = engine::EngineConfig::default()
    ///     .with_ime_handler(Box::new(|_tree, _event: &ImeEvent| {}));
    /// assert!(cfg.on_ime.is_some());
    /// ```
    #[must_use]
    pub fn with_ime_handler(mut self, handler: ImeHandler) -> Self {
        self.on_ime = Some(handler);
        self
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            title: "UI Engine".to_string(),
            // #1a1a2e en sRGB exacto (26/255, 26/255, 46/255).
            clear_color: srgb_rgba_from_hex(0x1A_1A_2E, 1.0),
            // Contraste de barras automático según la luminancia del fondo.
            system_bar_style: SystemBarStyle::Auto,
            android_window_policy: None,
            build_ui: None,
            // Sin animación por defecto: solo redraw por eventos.
            on_frame: None,
            on_resume: None,
            // Sin fase post-layout por defecto: comportamiento clásico.
            on_post_layout: None,
            // Sin handler IME por defecto: el motor enruta automáticamente al
            // editor enfocado con receptor (`WidgetTree::dispatch_ime`).
            on_ime: None,
            semantics: None,
        }
    }
}

impl fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineConfig")
            .field("title", &self.title)
            .field("clear_color", &self.clear_color)
            .field("system_bar_style", &self.system_bar_style)
            .field("android_window_policy", &self.android_window_policy)
            // La closure no es imprimible: solo se reporta su presencia.
            .field("build_ui", &self.build_ui.as_ref().map(|_| "FnOnce(…)"))
            .field("on_frame", &self.on_frame.as_ref().map(|_| "FnMut(…)"))
            .field(
                "on_post_layout",
                &self.on_post_layout.as_ref().map(|_| "FnMut(…)"),
            )
            .field("on_ime", &self.on_ime.as_ref().map(|_| "FnMut(…)"))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::SemanticStore;

    #[test]
    fn default_config_is_valid() {
        let cfg = EngineConfig::default();
        assert!(cfg.is_valid(), "EngineConfig::default() debe ser válido");
        assert!(
            !cfg.title.is_empty(),
            "el título por defecto no debe estar vacío"
        );
        assert!(
            cfg.build_ui.is_none(),
            "por defecto no hay builder (ventana vacía)"
        );
        assert_eq!(cfg.android_window_policy, None);
        assert!(
            cfg.on_frame.is_none(),
            "por defecto no hay handler por frame (solo redraw por eventos)"
        );
        assert!(
            cfg.on_post_layout.is_none(),
            "por defecto no hay fase post-layout (comportamiento clásico)"
        );
        assert!(
            cfg.on_ime.is_none(),
            "por defecto no hay handler IME (los eventos se descartan)"
        );
        assert_eq!(
            cfg.system_bar_style,
            SystemBarStyle::Auto,
            "por defecto el contraste de barras se deriva del clear_color"
        );
    }

    #[test]
    fn with_system_bar_style_installs_explicit_style() {
        let cfg = EngineConfig::default().with_system_bar_style(SystemBarStyle::DarkContent);
        assert_eq!(cfg.system_bar_style, SystemBarStyle::DarkContent);
        let debug = format!("{cfg:?}");
        assert!(debug.contains("DarkContent"), "{debug}");
    }

    #[test]
    fn runtime_options_default_has_no_opt_in_channels() {
        let mut options = RuntimeOptions::default();
        assert!(options.is_empty(), "sin canales opt-in por defecto");
        assert!(
            options.take_observer().is_none(),
            "sin observer por defecto"
        );
        assert!(
            options.take_semantics().is_none(),
            "sin handle semántico por defecto"
        );
    }

    #[test]
    fn runtime_options_builders_install_channels_and_take_consumes() {
        let handle = SemanticsHandle::new();
        let mut options = RuntimeOptions::default()
            .with_observer(Box::new(|_report: FrameReport| {}))
            .with_semantics(handle.clone());

        assert!(
            options.take_observer().is_some(),
            "el builder instala observer"
        );
        assert!(
            options.take_semantics().is_some(),
            "el builder instala el handle semántico"
        );
        // `take_*` consume: una segunda lectura no devuelve nada.
        assert!(options.take_observer().is_none());
        assert!(options.take_semantics().is_none());
        // El handle clonado por el caller sigue vivo y compartiendo el store.
        assert!(handle.with_store(SemanticStore::is_empty));
    }

    #[test]
    fn android_window_policy_default_is_safe_area() {
        // El default conserva el comportamiento "seguro" para apps que no
        // gestionan insets: barras visibles + márgenes de safe area.
        assert_eq!(
            AndroidWindowPolicy::default(),
            AndroidWindowPolicy::SafeArea
        );
        let options = RuntimeOptions::default();
        assert_eq!(
            options.android_window_policy(),
            AndroidWindowPolicy::SafeArea
        );
        // El default no instala ningún canal opt-in (constructor legacy).
        assert!(options.is_empty());
    }

    #[test]
    fn android_window_policy_builder_sets_edge_to_edge_and_is_not_empty() {
        let options =
            RuntimeOptions::default().with_android_window_policy(AndroidWindowPolicy::EdgeToEdge);
        assert_eq!(
            options.android_window_policy(),
            AndroidWindowPolicy::EdgeToEdge
        );
        assert!(
            !options.is_empty(),
            "una política no-default cuenta como opción configurada"
        );
        // Volver explícitamente a SafeArea restaura el camino clásico.
        let options = options.with_android_window_policy(AndroidWindowPolicy::SafeArea);
        assert!(options.is_empty());
    }

    #[test]
    fn frame_info_default_is_zeroed() {
        let info = FrameInfo::default();
        assert_eq!(
            info,
            FrameInfo {
                dt: 0.0,
                elapsed: 0.0,
                frame: 0,
                viewport: [0.0, 0.0],
                safe_area: [0.0; 4],
                keyboard_inset: 0.0,
            },
            "FrameInfo::default() debe ser todo a cero (sin animación acumulada)"
        );
    }

    #[test]
    fn with_frame_installs_handler_and_debug_reports_presence() {
        let cfg = EngineConfig::default().with_frame(Box::new(|_tree, _info| false));
        assert!(
            cfg.on_frame.is_some(),
            "with_frame debe instalar el handler"
        );

        // El Debug reporta la presencia del handler sin filtrar su cuerpo.
        let debug = format!("{cfg:?}");
        assert!(debug.contains("on_frame: Some"), "{debug}");
        assert!(debug.contains("FnMut(…)"), "{debug}");
    }

    #[test]
    fn with_post_layout_installs_handler_and_debug_reports_presence() {
        // B0-M03: la fase post-layout se instala por builder, igual que
        // `with_frame`; el Debug reporta su presencia sin filtrar el cuerpo.
        let cfg = EngineConfig::default()
            .with_post_layout(Box::new(|_tree: &mut WidgetTree, _viewport: [f32; 2]| {}));
        assert!(
            cfg.on_post_layout.is_some(),
            "with_post_layout debe instalar el handler"
        );

        let debug = format!("{cfg:?}");
        assert!(debug.contains("on_post_layout: Some"), "{debug}");
    }

    #[test]
    fn with_ime_handler_installs_handler_and_debug_reports_presence() {
        let cfg = EngineConfig::default()
            .with_ime_handler(Box::new(|_tree: &mut WidgetTree, _event: &ImeEvent| {}));
        assert!(
            cfg.on_ime.is_some(),
            "with_ime_handler debe instalar el handler"
        );

        let debug = format!("{cfg:?}");
        assert!(debug.contains("on_ime: Some"), "{debug}");
    }

    #[test]
    fn ime_event_from_winit_maps_every_variant() {
        use winit::event::Ime;

        assert_eq!(ImeEvent::from(Ime::Enabled), ImeEvent::Enabled);
        assert_eq!(ImeEvent::from(Ime::Disabled), ImeEvent::Disabled);
        assert_eq!(
            ImeEvent::from(Ime::Commit("hola".to_string())),
            ImeEvent::Commit("hola".to_string())
        );
        assert_eq!(
            ImeEvent::from(Ime::Preedit("ñ".to_string(), Some((0, 2)))),
            ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            }
        );
    }

    #[test]
    fn invalid_clear_color_is_rejected() {
        let cfg = EngineConfig {
            clear_color: [0.0, 1.5, 0.0, 1.0],
            ..EngineConfig::default()
        };
        assert!(!cfg.is_valid());
    }

    #[test]
    fn debug_omits_closure_body_and_reports_presence() {
        let empty = EngineConfig::default();
        let debug_empty = format!("{empty:?}");
        assert!(debug_empty.contains("build_ui: None"), "{debug_empty}");

        let with_ui = EngineConfig {
            build_ui: Some(Box::new(|tree: &mut WidgetTree| {
                tree.create_widget(None, Default::default(), crate::tree::Paint::None);
            })),
            ..EngineConfig::default()
        };
        let debug_ui = format!("{with_ui:?}");
        assert!(debug_ui.contains("FnOnce"), "{debug_ui}");
        // El contenido de la closure no es imprimible: no debe filtrarse nada
        // raro en el Debug (solo el placeholder).
        assert!(!debug_ui.contains("create_widget"), "{debug_ui}");
    }
}
