//! # engine
//!
//! Motor de UI retained-mode propio sobre `wgpu`/`winit`, escrito en Rust puro.
//!
//! No es un binding de Dioxus ni de ningún framework: el árbol de UI, el layout,
//! el texto y el input son módulos de este crate (el "producto").
//!
//! ## Plan de fases
//!
//! * **Fase 0** — esqueleto: workspace, ventana `winit`, superficie `wgpu`
//!   con clear color y manejo de DPI (Retina). Ver [`Renderer`].
//! * **Fase 1** — pipeline de render de primitivas: [`Scene`] de rects
//!   redondeados empaquetados como instancias, un render pass y un draw
//!   call por frame ([`Renderer::render`]).
//! * **Fase 2** — árbol de UI retained ([`tree::WidgetTree`]) con
//!   layout FlexBox (taffy 0.15 sobre el árbol, sin `TaffyTree` espejo) y
//!   generación de la [`Scene`] desde el layout. La app construye su UI con
//!   el builder de [`EngineConfig::build_ui`]; el re-layout en resize es
//!   automático.
//! * **Fase 3** — texto: shaping con `parley`/`fontique`
//!   ([`text::TextSystem`], DENTRO del árbol), measure de hojas conectado al
//!   flexbox (el texto mide su shaping), rasterización con `swash` a un atlas
//!   propio ([`glyph_atlas`], shelf-packer + `Texture2DArray`) y un segundo
//!   pipeline instanciado que dibuja los glifos en el MISMO render pass que
//!   los rects, con z-order exacto por tramos ([`scene::SceneSpan`]).
//! * **Fase 4** — input y eventos ([`input`]): hit-testing en orden
//!   de pintado inverso, hover/click/focus con handlers sobre el árbol
//!   ([`tree::WidgetTree::set_on_click`]), scroll 2D (offset/max/clamp por
//!   eje, translate+clip 2D, rueda LineDelta.x/y y PixelDelta, pan táctil
//!   2D) con clip por tramo en GPU (`set_scissor_rect`), y separación
//!   layout-dirty/paint-dirty: scrollear o cambiar un color NO re-computa el
//!   flexbox ([`tree::WidgetTree::needs_layout`] vs
//!   [`tree::WidgetTree::needs_scene`]).
//! * **Fase 5** — Android ([`run_android`]): NativeActivity (sin
//!   código Java; `android-activity` 0.6 consumida vía el re-export de
//!   winit, feature `android-native-activity` solo en el target), ciclo de
//!   vida correcto (suspend → soltar renderer; resume → re-crear superficie;
//!   recuperación de superficie muerta con presupuesto acotado), backends
//!   Vulkan/GLES de wgpu, y máquina TÁCTIL en [`input`]
//!   ([`InputState::handle_touch`]): tap = click, drag sobre contenedor
//!   scrolleable = pan (mismo signo que la rueda), slop de
//!   [`TOUCH_TAP_MAX_DISTANCE`] px decide tap vs pan. El flujo desktop no
//!   cambia: `run` y los tests de CPU quedan intactos (738 en el workspace
//!   completo, 0 warnings host+android).
//! * **F6 (COMPLETADA)** — Teclado: captura de `KeyboardInput`/`ModifiersChanged`,
//!   foco de widget migrado a [`tree::WidgetTree`] (`set_focus`/`focused`),
//!   ruteo de teclas al widget enfocado (`set_on_key`). Teclado v1 entregado.
//! * **F7 (COMPLETADA)** — Edición de texto: [`text_edit::TextEditState`]
//!   (cursor/selección en chars, también en modo multilínea), métricas de
//!   caret/selección en [`text::TextLayout`] (single-line y multilínea visual),
//!   eventos de foco (`on_focus`/`on_blur` disparados por `set_focus`),
//!   componente [`text_field::TextField`] (placeholder, caret, clipboard
//!   `arboard` en no-Android) y componente [`text_area::TextArea`] (Enter =
//!   `\n`, wrap real, scroll vertical y caret/selección por línea visual).
//!   Edición de texto v1 entregada.
//! * **F9 (COMPLETADA)** — Drag & drop v1 ([`drag`]): `set_on_drag` con
//!   fases Started/Moved/Ended/Cancelled, umbral `DRAG_SLOP_PX`, captura
//!   en el widget presionado, supresión de click durante drag. Mouse only;
//!   motivación: timelines (scrub, mover clips, trim). Drag & drop v1
//!   entregado.
//! * **S0 (COMPLETADA)** — Gestos táctiles opt-in ADITIVOS: long press
//!   ([`long_press`], deadline de 500 ms con reloj inyectado) y drag táctil
//!   (`set_on_touch_drag`, ranura separada de `on_drag`) para tiradores. No
//!   amplían el drag de ratón; suprimen pan/click/long press de su gesto y no
//!   cambian el foco.
//! * **F10 (COMPLETADA)** — Scroll completo entregado: routing axis-aware,
//!   `Overflow::Scroll`, `scroll_max` canónico, [`scrollbar::ScrollBar`] con
//!   thumb arrastrable y hook `on_scroll`. El input táctil incluye PAN 1:1 y
//!   FLING/momentum v1 (tracker con ventana de 100 ms, decaimiento
//!   exponencial y scheduler `WaitUntil`; solo `set_scroll_offset`).
//! * **F11 (COMPLETADA)** — Animación entregada: [`EngineConfig::on_frame`]
//!   con [`config::FrameInfo`] (`dt`/`elapsed`/`frame`) y redraw encadenado
//!   mientras el handler ([`config::FrameHandler`]) devuelva `true`; `None` =
//!   loop `Wait` clásico.
//! * **F12 (COMPLETADA)** — Texturas entregadas: [`tree::Paint::Texture`]
//!   (handle), [`texture::TextureStore`] CPU RGBA con generaciones,
//!   [`scene::SceneTexture`] en la emisión y pipeline de quads texturizados
//!   con upload perezoso.
//! * **F13 (COMPLETADA)** — Canvas — [`tree::Paint::Canvas`] con
//!   [`canvas::CanvasStore`] de segmentos de línea (coords locales escaladas
//!   al rect), emisión en la secuencia de spans y pipeline de segmentos
//!   instanciados. Desbloquea waveforms, grillas y marcadores.
//! * **F14a (COMPLETADA)** — Orientación nativa: re-sync del extent de
//!   superficie con el tamaño vivo de la ventana (fix de rotación 90°) +
//!   FrameInfo::viewport.
//! * **F14b (COMPLETADA)** — Safe area insets: FrameInfo::safe_area (px
//!   lógicos L/T/R/B) alimentado por JNI en Android (cutout + barras del
//!   sistema) y temas con layoutInDisplayCutoutMode; cero en desktop. En este
//!   estado Android configura la ventana *edge-to-edge* de forma determinista
//!   (barras visibles, sin reserva doble del sistema) y aplica los insets como
//!   padding de contenido de la raíz por defecto
//!   ([`AndroidWindowPolicy::SafeArea`]); [`AndroidWindowPolicy::EdgeToEdge`]
//!   permite dibujar detrás de las barras sin márgenes automáticos. Desktop
//!   (macOS) no cambia.
//! * **F15 (esta fase)** — Style helpers: Alignment de 9 posiciones
//!   (main/cross automático) + padding/margin chainable sobre taffy::Style.
//! * **Sistema reactivo** ([`state`]) — `Signal` con entrega diferida al
//!   hilo UI vía `EventLoopProxy`, bindings `bind_text`/`bind_background`/
//!   `bind_style` con invalidación granular que reutiliza el sistema de
//!   revisiones; además estado local de componente (`State`, newtype sobre
//!   `Signal` con `Deref`), valores derivados `Computed` con dependencias
//!   automáticas (skip por igualdad, propagación diferida) y `Effect` con
//!   `dispose()`; además `Context` de aplicación tipado por `TypeId` exacto
//!   (spec §6, v1 a nivel de aplicación): valores en `Arc` con handle
//!   `Clone` capturable en closures, API `insert`/`get`/`contains`/`remove`.
//!   Además `Store<S>` de estado estructurado (spec §7, F6): acciones
//!   centralizadas (`dispatch`, única vía de escritura, skip por igualdad)
//!   y selectores selectivos (`select(|s| ...)` retorna un `Computed` que
//!   notifica SOLO cuando la parte proyectada cambia); además `Resource<T, E>`
//!   (máquina `Idle → Loading → Ready | Failed` con stale-guard y `load_with`
//!   en hilo std), `persist(store, codec)` (persistencia sin dependencias:
//!   formato vía closures del usuario, restauración con anti-eco y
//!   auto-guardado por cambio efectivo) y `DevTools` (inspector del hub con
//!   historial consultable) — spec §8 completa.
//! * **FASE A (COMPLETADA)** — Estabilización del core: garantías duras en
//!   reactividad (hop-limit de 64 contra livelock en ciclos indirectos de
//!   `Computed`/`Effect`, `TrackingGuard` RAII panic-safe, entrega de
//!   notificaciones FUERA del lock — crear/dropear señales en callbacks ya
//!   no deadlocka —, `Resource` con época anti-pisado y `catch_unwind` del
//!   worker), ciclo de vida del árbol corregido (cache del padre en reparent,
//!   `clear()` dispara `on_remove`, assert incondicional de duplicados),
//!   GPU con recuperación unificada desktop+Android de `SurfaceLost`/errores
//!   de validación (presupuesto acotado) y reconstrucción de pipelines al
//!   cambiar el formato de superficie, persistencia con escritura atómica
//!   (`fs_atomic`: tmp+fsync+rename) y `PersistError`/`persist_fallible`
//!   que distingue primera ejecución de datos corruptos, y benches de
//!   rendimiento con criterion (`cargo bench -p engine --bench core`;
//!   ver `design/benches-fase-a.md`).
//! * **Backlog F14+** — insets de macOS fullscreen (notch) vía objc2-app-kit,
//!   overlays/menús contextuales, click derecho, multi-line, IME, blink de
//!   caret, clipboard Android (JNI), radius en texturas.
//!
//! ## Punto de entrada
//!
//! Las aplicaciones arrancan con [`run`], pasando una [`EngineConfig`] cuyo
//! `build_ui` construye el árbol (estilos flexbox con `taffy`, re-exportado
//! por este crate para que las apps no gestionen esa dependencia). Para
//! diagnóstico F02, [`run_with_observer`] arranca el mismo motor entregando un
//! [`FrameReport`] por intento de frame válido (timings CPU y snapshot de
//! recursos/contadores del último envío). [`run_with_options`] compone ese
//! observer con un [`SemanticsHandle`] opt-in (proyección macOS) sin cambiar
//! [`EngineConfig`] ni las firmas de [`run`]/[`run_with_observer`]:
//!
//! En Android, [`run_android`] conserva su firma y usa por defecto
//! [`AndroidWindowPolicy::SafeArea`]: barras del sistema visibles y contenido
//! con los insets de safe area aplicados como padding de contenido de la raíz.
//! Además, la evitación automática del IME aplica al padding inferior efectivo
//! `max(safe_bottom, keyboard)` y, solo con `keyboard_inset > 0`, revela una vez
//! el foco en su ancestro scrolleable; `FrameInfo::viewport` y `safe_area` no se
//! mutan. Un consumidor que reserve espacio por su cuenta (inset manual o
//! `adjustResize`/`ViewportResize`) puede llamar a
//! [`tree::WidgetTree::set_ime_auto_avoidance`]`(false)`;
//! `ui::ime::KeyboardAvoidance` lo hace automáticamente.
//! `run_android_with_options` acepta además un [`RuntimeOptions`] con
//! [`AndroidWindowPolicy::EdgeToEdge`] para dibujar detrás de las barras (sin
//! márgenes automáticos) y con el resto de canales opt-in. Las apps Android
//! que aplicaban `FrameInfo::safe_area` a mano deben retirar ese padding
//! manual o seleccionar `EdgeToEdge` para no duplicar márgenes.
//!
//! ```no_run
//! use engine::tree::{Paint, WidgetTree};
//! use engine::taffy::prelude::*;
//! use engine::{EngineConfig, run};
//!
//! run(EngineConfig {
//!     title: "Mi ventana".to_string(),
//!     build_ui: Some(Box::new(|tree: &mut WidgetTree| {
//!         // La raíz SIEMPRE llena la viewport (el motor lo garantiza).
//!         let root = tree.create_widget(None, Style::default(), Paint::None);
//!         let panel = tree.create_widget(
//!             Some(root),
//!             Style { flex_grow: 1.0, ..Style::default() },
//!             Paint::Solid { color: [0.1, 0.1, 0.2, 1.0] },
//!         );
//!         tree.set_corner_radius(panel, 8.0);
//!     })),
//!     ..EngineConfig::default()
//! })?;
//! # Ok::<(), engine::EngineError>(())
//! ```

/// Animaciones declarativas estilo CSS Animations (fase 1) y transiciones
/// implícitas estilo CSS Transitions (fase 2): `@keyframes`, `animation-*`,
/// `transition-*`, easing, direcciones y `fill-mode`. CPU puro; el árbol las
/// ejecuta frame a frame con reloj inyectado.
// En Android `winit` es el fork vendorizado (`vendor/winit-android`), declarado
// con el alias `winit_android` (ver `engine/Cargo.toml`). Este alias hace que todo
// el crate siga escribiendo `winit::...`; en escritorio no existe y se usa el
// winit oficial.
#[cfg(target_os = "android")]
extern crate winit_android as winit;

#[cfg(target_os = "android")]
pub mod android_external_storage;
/// Recepción de intents Android en Rust (TAREA 012-B). La API existe en todas
/// las plataformas; fuera de Android no entrega eventos.
pub mod android_intent;
pub mod animation;
/// Canvas (Fase 13): buffers de segmentos de línea para waveforms/marcas — la
/// app escribe líneas en coords locales y el renderer las escala al rect del
/// widget.
pub mod canvas;
/// Clipboard v1 (Fase 7): fachada de texto plano sobre `arboard` en desktop y
/// backend JNI propio en Android (texto plano, gate de primer plano).
pub mod clipboard;
pub mod color;
mod colorspace;
pub mod config;
/// Doble tap v1 (W1): tipos neutrales del gesto táctil de doble toque
/// (info, ventana de 300 ms y 24 px) — el dispatch vive en input.rs.
pub mod double_tap;
/// Drag v1 (Fase 9): tipos neutrales del arrastre (fases, info, umbral
/// slop) — el dispatch vive en input.rs.
pub mod drag;
pub mod error;
/// Escritura atómica de archivos pequeños (tmp hermano + fsync + rename) y
/// lectura que propaga `NotFound` sin fusionarlo con datos corruptos.
pub mod fs_atomic;
/// Saneamiento geométrico de bordes/radio (Fase 1C): longitudes, colores y
/// radio efectivo. Módulo PRIVADO del crate.
mod geometry;
pub mod glyph_atlas;
/// Perfil gráfico del adaptador: variante del shader de rects (P073).
mod gpu_profile;
#[cfg(feature = "images")]
pub mod image;
#[cfg(feature = "image-processing")]
pub mod image_ops;
pub mod input;
/// Teclado v1 (Fase 6): tipos neutrales de teclas, modificadores y ruteo
/// de teclas al widget con foco.
pub mod keyboard;
/// Listeners por nodo y evento (Fase 1A): tipos de almacenamiento, fases y
/// generación global de [`ListenerId`]s. El despacho vive en [`tree::WidgetTree`].
pub mod listeners;
/// Long press v1 (S0): tipos neutrales del gesto táctil de pulsación larga
/// (fases, info, deadline de 500 ms) — el dispatch vive en input.rs.
pub mod long_press;
#[cfg(target_os = "macos")]
mod macos_trash;
/// Pinch v1: gesto de dos puntos normalizado a un delta multiplicativo.
pub mod pinch;
/// Diagnóstico de render (F02): snapshot puro de recursos GPU estimados
/// (bytes SOLICITADOS, no VRAM real), contadores del último frame presentado
/// y tipos de timings CPU/reporte para el observer de `run_with_observer`.
/// Sin tiempos de GPU.
pub mod render_stats;
pub mod renderer;
/// Estado de interfaz que guarda la plataforma (Android `onSaveInstanceState`),
/// como bytes opacos que produce y consume `ui`.
pub mod saved_state;
pub mod scene;
/// ScrollBar (Fase 10b): track + thumb acoplado a un scrollable — thumb
/// arrastrable (F9), sincronización vía hook on_scroll.
pub mod scrollbar;
/// Texto estático SELECCIONABLE y copiable, opt-in (S1/S3): solo lectura, sin
/// edición/IME, con selección por ratón o long press, tiradores, menú
/// Copiar/Seleccionar todo y semántica de texto.
pub mod selectable_text;
/// Semántica de accesibilidad (F16): proyección CPU del árbol a
/// [`accesskit::TreeUpdate`] — metadata opt-in ([`SemanticStore`]) y mapeo de
/// roles/estado. Sin bindings nativos: los adaptadores de plataforma viven en
/// `a11y_macos` / `a11y_android`.
pub mod semantics;
pub mod state;
/// Style helpers (Fase 15): alineación de 9 posiciones automática (main/cross
/// según flex_direction) + padding y margin chainable sobre taffy::Style.
/// Directorio de persistencia por plataforma (estable; en Android filesDir,
/// NUNCA cache/): resuelve y crea `<base>/<app_id>` saneado.
pub mod storage;
pub mod style;
/// Estilo de los íconos de las barras del sistema Android: `Auto` por
/// luminancia del clear color, o forzado por la app en arranque/ejecución.
pub mod system_bar;
pub mod text;
/// Área de texto multilínea v1 (Fase 7): edición con `\n`, wrap real de
/// parley, caret/selección por línea visual y scroll vertical.
pub mod text_area;
/// Vista de composición compartida por TextField/TextArea: presentación,
/// caret/selección/preedit por char y subrayados desde TextLayout. Módulo
/// PRIVADO: sin export público.
#[allow(dead_code)]
mod text_composition;
/// Edición de texto v1 (Fase 7): estado (texto+cursor+selección en chars)
/// y mapeo tecla→operación.
pub mod text_edit;
/// Helpers internos compartidos por los editores (notificación de cambios,
/// clipboard y geometría/paint). Módulo PRIVADO: sin export público.
#[allow(dead_code)]
mod text_editor_common;
/// Campo de texto single-line (Fase 7): componente con placeholder,
/// selección, caret y clipboard.
pub mod text_field;
/// Protocolo neutral de entrada de texto (S1): snapshots de editor, comandos
/// con shadow, sesiones/revisión/ack y mailbox acotada. No depende de JNI ni
/// de `winit`; el registro por widget vive en [`tree::WidgetTree`].
pub mod text_input;
/// Comandos del IME que se cruzaron con una edición de Rust (P081).
mod text_input_rebase;
/// Núcleo privado de selección táctil: menú contextual engine-owned, tiradores,
/// watcher de liveness y mapeo puro acción→atajo. No posee handlers de editor
/// ni estado de foco/IME.
#[allow(dead_code)]
mod text_selection;
/// Texturas (Fase 12): almacén CPU RGBA — las apps suben frames/imágenes y el
/// renderer las sube a GPU por generación.
pub mod texture;
#[cfg(feature = "images")]
pub use image::{ImageData, ImageError, decode_image, load_image_bytes, load_image_file};
pub mod tree;
/// View Transitions (fase 9b): transición animada entre dos estados de un
/// subárbol, con crossfade y morph de elementos nombrados.
pub mod view_transition;
/// Scheduler de wakes programados (2B-D4): cola de deadlines por widget y
/// entrega segura por el event loop con el patrón `invoke_slot`.
mod wake;

/// Backend JNI Android del clipboard de texto plano (`ClipboardManager` +
/// `ClipData`), síncrono en el hilo UI y con gate de primer plano. Módulo
/// PRIVADO: la fachada pública sigue siendo [`clipboard`] y no se añaden
/// exports. En tests del host se compila la parte pura (gate, identidad,
/// límite y UTF-16) sin `jni` ni `AndroidApp`.
#[cfg(any(target_os = "android", test))]
mod android_clipboard;
/// Lector JNI de WindowInsets para Android (NativeActivity hasCode=false): escalera
/// por SDK 26/28/30+, JMethodID cacheados, degradación a None en error.
// Habilita el módulo en tests del host para ejercitar la parte pura (api_tier/system_bars_mask/merge_cutout).
#[cfg(any(target_os = "android", test))]
mod android_insets;
/// Avisos de insets de Android (barras, recorte y teclado).
#[cfg(any(target_os = "android", test))]
mod android_insets_events;
/// Detección JNI de `prefers-reduced-motion` en Android (`Settings.Global`).
/// Módulo privado; en tests del host se compila solo la decisión pura
/// escala → movimiento reducido.
#[cfg(any(target_os = "android", test))]
mod android_motion;
/// BACK de Android 13+ (`OnBackInvokedCallback`).
#[cfg(any(target_os = "android", test))]
mod android_platform_back;
/// Safe area (Fase 14b): almacén interno de insets por lado; Android lo escribe
/// vía JNI y el frame handler lo expone como FrameInfo::safe_area en px lógicos.
/// La política Android por defecto (SafeArea) lo aplica además como padding de
/// contenido de la raíz para que el contenido empiece debajo de las barras.
mod safe_area;

/// Evitación del IME por defecto en Android: geometría del revelado one-shot
/// del foco dentro de su ancestro scrolleable. El estado vive en
/// [`tree::WidgetTree`]; este módulo es privado.
mod ime_avoidance;

/// Transporte JNI Android de entrada de texto (IME) sobre el protocolo
/// neutral [`text_input`]: sesiones/revisiones, mailbox acotada y jobs Java
/// programados en el hilo UI. En producción solo existe en Android (el
/// backend JNI está gateado al target); en tests del host se compila la parte
/// pura (mapeo de comandos/validación UTF-16) sin `jni` ni `AndroidApp`.
#[cfg(any(target_os = "android", test))]
mod android_ime;

/// Presenter JNI Android del menú nativo de selección sobre el protocolo
/// neutral W1: métodos Java congelados de `ActionModeNativeActivity`,
/// callback `nativeSelectionActionMode(JII)V`, mailbox acotada y jobs en el
/// hilo Java. Módulo PRIVADO: sin export público. En tests del host se
/// compila la parte pura (token/evento/bit, mailbox, wake y generaciones).
#[cfg(any(target_os = "android", test))]
mod android_action_mode;

/// Botón Back de Android (R03-B7): decisión pura de consumo (IME/editor, menú
/// de selección o handler de app) y `Activity.finish()` por JNI cuando nadie
/// lo atiende. El módulo es privado; el registro de handlers se expone por
/// `WidgetTree`. La política y el hook de pruebas host no requieren JNI.
mod android_back;

/// Cierre seguro de la Activity Android: estados del cierre, turnos entre
/// generaciones y espera de `Destroy` sin event loop. La lógica pura se prueba
/// en el host.
#[cfg(any(target_os = "android", test))]
mod android_close;

/// Contención de panics de una generación Android.
#[cfg(any(target_os = "android", test))]
mod android_panic;

/// Trabajo hecho de partes independientes que termina aunque falle alguna. Lo comparten
/// el árbol y el desmontaje de `ui`.
#[doc(hidden)]
pub mod unwind;

/// Inyección de fallos para QA (feature `qa-fault-injection`, off por defecto).
#[cfg(feature = "qa-fault-injection")]
pub mod qa_faults;

/// Presenter nativo de selección de macOS (W5a, concurrente). Declaración
/// privada para que el wiring de `App` compile en cuanto exista el archivo;
/// el motor no exporta tipos de este módulo.
#[cfg(target_os = "macos")]
mod macos_selection_menu;

/// Detección de `prefers-reduced-motion` en macOS vía `NSWorkspace`. Módulo
/// privado: `App` resuelve el override por entorno y aplica el valor al árbol.
#[cfg(target_os = "macos")]
mod macos_motion;

mod app;

#[cfg(test)]
mod editor_reveal_tests;

#[cfg(test)]
mod lifecycle_2d_internal_tests;
#[cfg(test)]
mod p081_cursor_tests;
#[cfg(test)]
mod reveal_nested_tests;
#[cfg(test)]
mod tab_android_tests;
// Lógica pura del fork de winit para Android: el fork solo compila en Android, así que sus
// tests se ejecutan aquí, en escritorio.
#[cfg(test)]
#[path = "../../vendor/winit-android/src/platform_impl/android/key_action.rs"]
mod winit_android_key_action;
#[cfg(test)]
#[path = "../../vendor/winit-android/src/platform_impl/android/surface_size.rs"]
mod winit_android_surface_size;

/// Adaptador AccessKit de macOS (F16): puente `accesskit_winit` ↔ eventos de
/// winit. Gateado al target (la dependencia solo se descarga ahí).
#[cfg(any(windows, target_os = "macos"))]
pub mod a11y_macos;

/// Adaptador AccessKit de Android (F16): `InjectingAdapter` manual sobre JNI
/// (NativeActivity, sin GameActivity). Requiere la feature `a11y-android`
/// porque arrastra `accesskit_android` + su DEX embebido.
#[cfg(all(target_os = "android", feature = "a11y-android"))]
pub mod a11y_android;

/// Re-export de `taffy` (pinned `0.15`): las apps construyen los
/// `taffy::Style` de la UI a través de aquí, sin declarar la dependencia ni
/// arriesgar una versión incompatible con la del motor.
pub use taffy;

/// Re-export de `parley` (pinned `0.12`): los tipos de [`text`] (p. ej.
/// `parley::FontData` dentro de [`text::ResolvedFont`]) son parte de la API
/// pública y las apps avanzadas pueden inspeccionarlos sin declarar la
/// dependencia.
pub use parley;

pub use android_intent::{
    AndroidIntent, AndroidIntentDiagnostics, AndroidIntentEvent, AndroidIntentExtra,
    AndroidIntentHandler, AndroidIntentHandlerError, AndroidIntentOrigin,
    android_intent_diagnostics, clear_android_intent_handler, set_android_intent_handler,
};
pub use animation::{
    ANIMATION_TICK, AnimProp, AnimValue, Animation, AnimationEvent, AnimationEventKind,
    AnimationId, AnimationPhase, AnimationRange, AnimationRangeEndpoint, AnimationRangeName,
    AnimationTimeline, Choreography, ChoreographyId, ColorSpace, CompositeOperation, Direction,
    Easing, FillMode, HueInterpolation, Iterations, KeyframeBuilder, Keyframes, OffsetPath,
    OffsetPathParseError, OffsetRotate, RaySize, ScrollAxis, Spring, StepPosition, Transition,
    TransitionEvent, TransitionEventKind, TransitionProp, phase, sample, sample_progress,
    spring_settle_duration_ms,
};
pub use app::{run, run_with_observer, run_with_options};
#[cfg(target_os = "android")]
pub use app::{run_android, run_android_with, run_android_with_options};
pub use canvas::{CanvasBuffer, CanvasHandle, CanvasLine, CanvasStore};
pub use clipboard::{Clipboard, ClipboardError};
pub use config::{
    AndroidWindowPolicy, EngineConfig, FrameHandler, FrameInfo, FrameObserver, ResumeHandler,
    RuntimeOptions, UiBuilder,
};
pub use double_tap::{
    DOUBLE_TAP_MAX_DELAY, DOUBLE_TAP_MAX_DISTANCE, DoubleTapHandler, DoubleTapInfo,
};
pub use drag::{DRAG_SLOP_PX, DragHandler, DragInfo, DragPhase, delta_between, exceeds_slop};
pub use error::EngineError;
pub use fs_atomic::{read_file, write_atomic};
pub use glyph_atlas::{ATLAS_SIZE, GlyphAtlas, GlyphKey};
pub use input::{InputOutcome, InputState, TOUCH_TAP_MAX_DISTANCE, WHEEL_LINE_HEIGHT, hit_test};
pub use keyboard::{EngineKey, KeyInfo, KeyModifiers, KeyboardState, route_key};
pub use listeners::{EventKind, ListenerId, ListenerPhase};
pub use long_press::{LONG_PRESS_DELAY, LongPressHandler, LongPressInfo, LongPressPhase};
#[cfg(target_os = "macos")]
pub use macos_trash::trash_file;
pub use pinch::{PinchHandler, PinchInfo, PinchPhase};
pub use render_stats::{FrameCounts, FrameReport, FrameTimings, GpuResourceStats, RenderStats};
pub use renderer::Renderer;
pub use scene::{
    BoxShadow, ClipPath, ClipRect, ClipShape, FilterFn, FilterStep, GlyphInstance, LayerParams,
    Rect, RectInstance, Scene, SceneCanvas, SceneGlyph, SceneSpan, SceneTextSpan, SceneTexture,
    SpanScissor, clip_contains_point, intersect_clips, rect_contains, span_scissor,
};
pub use scrollbar::{Orientation, ScrollBar, ScrollBarOpts, ScrollBarVisibility};
pub use selectable_text::{SelectableText, SelectableTextOpts};
pub use semantics::{
    ForeignSemanticTree, SemanticInfo, SemanticRole, SemanticStore, SemanticsHandle,
    project_semantics,
};
pub use storage::storage_dir;
pub use style::{Alignment, StyleHelpers};
pub use system_bar::{SystemBarStyle, set_system_bar_style};
pub use text::{
    CaretAffinity, GlyphBitmap, ResolvedFont, TextLayout, TextLineBounds, TextRect, TextStyle,
    TextSystem,
};
pub use text_area::{TextArea, TextAreaHeightMode, TextAreaOpts};
pub use text_edit::{EditAction, TextEditSnapshot, TextEditState};
pub use text_field::{EnterHandler, TextField, TextFieldOpts};
pub use text_input::{InputFilter, KeyboardType, TextInputKind};
pub use texture::{CpuTexture, TextureId, TextureStore};
pub use tree::{
    Axis, BackHandler, BackHandlerId, BackfaceVisibility, Border, ChangeDispatchDiagnostics,
    ChangeListener, ClickHandler, FocusHandler, FocusOrigin, FocusPolicy, HoverHandler,
    ImeReceiver, KeyHandler, OverflowContribution, Paint, RevealOptions, ScrollBehavior,
    ScrollMetrics, ScrollMode, ScrollPolicy, ScrollResult, ScrollSnapAlign, ScrollSnapStop,
    ScrollSnapStrictness, ScrollSnapType, Strictness, TransformStyle, TreeId, TreeIdExhausted,
    WidgetData, WidgetId, WidgetTree,
};
pub use view_transition::{ViewTransitionId, ViewTransitionOptions, ViewTransitionStyle};
pub use wake::{WakeError, WakeHandler, WakeSignal, WakeToken};
/// Tipo que recibe `android_main` (el `AndroidApp` de `android-activity`).
///
/// Es el mismo tipo que expone `winit::platform::android::activity::AndroidApp`;
/// se re-exporta para que las apps consumidoras escriban
/// `pub fn android_main(app: engine::AndroidApp)` sin declarar `winit` en su
/// `Cargo.toml`. En Android el motor usa el fork vendorizado de winit
/// (`vendor/winit-android`) y habilita `android-native-activity` por su cuenta.
#[cfg(target_os = "android")]
pub use winit::platform::android::activity::AndroidApp;
