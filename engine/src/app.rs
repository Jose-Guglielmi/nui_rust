//! Arranque del event loop y glue con `winit`.
//!
//! Implementa [`ApplicationHandler`] (winit 0.30): la ventana y toda la
//! inicialización de `wgpu` ocurren dentro de [`ApplicationHandler::resumed`],
//! no antes de correr el loop.
//!
//! ## El primer frame (ventana oculta hasta el primer present)
//!
//! En macOS, una ventana que nace visible puede ser **compuesta en pantalla
//! antes del primer `queue.present()`** de wgpu: el usuario ve el gris del
//! sistema durante unas decenas de ms (flash intermitente según el timing del
//! runloop de cada lanzamiento).
//!
//! Blindaje (el patrón canónico de egui/iced/motores de juego): la ventana se
//! crea con `with_visible(false)` —una ventana invisible no se compone, así
//! que AppKit no puede mostrar contenido sin pintar— y tras el PRIMER present
//! exitoso se llama `set_visible(true)` UNA sola vez ([`App::pending_show`]).
//! La primera imagen que ve el usuario ya está pintada. Si la superficie no
//! entrega textura mientras la ventana está oculta, se reintenta de forma
//! acotada ([`FIRST_SHOW_MAX_ATTEMPTS`]) y como último recurso se muestra
//! igualmente: mejor eso que una ventana invisible; `Focused(true)` repinta
//! en cuanto AppKit la active.
//!
//! Las transiciones de visibilidad posteriores (`Focused(true)`,
//! `Occluded(false)`) siguen re-marcando `dirty` para repintar un frame por
//! transición: es lo que cubre reabrir tras Cmd+H o des-minimizar.
//!
//! ## Flujo Fase 2: árbol de UI → layout → escena
//!
//! La app construye el [`WidgetTree`] con el builder de [`EngineConfig`]
//! (una sola vez, en `resumed`). Cada frame que toca pintar, `render_frame`
//! pregunta `tree.needs_layout(viewport)` —true si el árbol mutó (revisión)
//! o la viewport cambió (resize/DPI)— y en tal caso ejecuta
//! `compute_layout` → **fase post-layout** → `build_scene` sobre un `Scene`
//! de staging persistente (su revisión queda monotónica, requisito de la
//! cache del renderer). El dirty flag de Fase 0 encadena el resto: `Resized`
//! marca dirty → el redraw detecta viewport nueva → re-layout → re-render.
//!
//! ## Fase post-layout (B0-M03)
//!
//! Antes de FASE B no existía punto entre `compute_layout` y `build_scene`:
//! un efecto que consultaba geometría veía la del frame ANTERIOR. Desde
//! B0-M03 el motor ejecuta, exactamente ahí y sólo si el layout corrió este
//! frame ([`should_run_post_layout`]): primero los hooks POR WIDGET del árbol
//! ([`WidgetTree::run_post_layout_hooks`], autoscroll real de controles) y
//! después [`EngineConfig::on_post_layout`], con el árbol mutable y la viewport
//! lógica. El handler ve `tree.layout(id)` FRESCO y sus mutaciones paint-only
//! ([`WidgetTree::set_paint`], [`WidgetTree::set_scroll_offset`]) entran en
//! la escena del MISMO frame; las que dirtyan layout se re-procesan al
//! SIGUIENTE frame — estrategia acotada que no puede generar un ciclo
//! layout→hook→layout dentro del frame. Si tras la fase post-layout el árbol
//! sigue con `needs_layout` (un hook creó geometría/nodos), el motor pide UN
//! redraw de asentamiento dentro de un presupuesto acotado
//! ([`POST_LAYOUT_SETTLE_BUDGET`]); el presupuesto se renueva sólo con una
//! mutación/evento externo, nunca por el propio encadenado. Contrato completo
//! en [`crate::config::PostLayoutHandler`]. Sin hooks/handler configurados el
//! flujo es bit-idéntico al clásico.
//!
//! F12 (texturas): los widgets con `Paint::Texture` solo referencian
//! handles; los píxeles viven en el almacén del propio árbol
//! (`WidgetTree::textures`). `render_frame` entrega ese almacén al renderer
//! en cada frame, en préstamo SOLO LECTURA (`&TextureStore`): el renderer
//! rasteriza desde él y jamás lo muta — la única cesión del almacén en
//! todo el archivo es esa llamada (`App::render_frame`, camino compartido
//! por desktop y Android).
//!
//! ## Flujo Fase 4: input event-driven con contadores separados
//!
//! El [`InputState`] (campo `input` de [`App`]) consume los eventos de
//! ventana de input (CursorMoved/Entered/Left, MouseInput, MouseWheel —
//! desde Fase 5, Touch, y desde Fase 6 KeyboardInput/ModifiersChanged con
//! ruteo al widget enfocado) ANTES del manejo existente: hit-testea contra el
//! árbol, dispara handlers (hover/click) y scrollea contenedores. Su
//! [`InputOutcome`](crate::input::InputOutcome) alimenta el
//! dirty flag (`repaint`) y el cursor visual (`cursor_changed` →
//! `window.set_cursor`, UNA vez por cambio, no por evento). Tras un handler
//! que muta la UI, los contadores del árbol deciden el rebuild del frame:
//! `needs_layout` (estilo/estructura) pide re-layout, y `needs_scene` (paint/
//! scroll) SOLO re-empaqueta la escena — scrollear una lista de 1000 items no
//! re-computa flexbox ni re-shapea texto. El fling táctil se integra desde
//! `about_to_wait` con reloj inyectado: un tick de 16 ms que solo mueve
//! `scroll_offset`, marca `dirty` si hubo cambio y programa `WaitUntil`; al
//! terminar no deja wake pendiente.
//!
//! ## Animación (F11): redraw encadenado
//!
//! * Animación (F11): [`EngineConfig::on_frame`] — redraw encadenado
//!   mientras el handler devuelva `true` ([`FrameInfo`] con `dt`/`elapsed`/
//!   `frame`); `None` = loop `Wait` clásico.
//!
//! Con handler presente el motor pide UN redraw de arranque ("kick") en
//! [`ApplicationHandler::resumed`]; en cada `RedrawRequested` — tras el
//! render del frame — invoca el handler ([`App::run_frame_handler`]) con la
//! información temporal del frame. Si devuelve `true`,
//! `window.request_redraw()` encadena el frame siguiente; si devuelve
//! `false`, el loop vuelve a dormir en `Wait` hasta el próximo evento
//! externo (CPU ~0% quieta, igual que siempre). El handler puede mutar el
//! árbol: sus dirty flags se recogen en el frame SIGUIENTE (`render_frame`
//! re-computa layout/escena como hoy). Un panic del handler no se captura:
//! es el contrato del engine. Desktop garantizado; Android best-effort
//! (mismo camino — el backend también entrega `RedrawRequested` — pero el
//! par suspend/resume puede congelar la animación mientras no hay
//! superficie).
//!
//! ## Observer de diagnóstico (F02)
//!
//! [`run_with_observer`] instala un [`FrameObserver`] privado en [`App`]. Tras
//! cada intento de frame VÁLIDO (presentado o saltado de verdad), y ANTES de
//! `on_frame`, el motor construye UN [`FrameReport`] y lo entrega en el hilo
//! UI: no expone el árbol ni la ventana. `presented` describe el intento;
//! `stats.frame` sigue siendo el último frame enviado a `Queue::present` (en un
//! skip queda stale a propósito), mientras `stats.atlas`/`stats.resources`
//! reflejan el renderer al construir el reporte; `timings` mide CPU de
//! layout/escena (app) y pack/submit (renderer). Los errores de render no se
//! reportan (ni los fatales ni los recuperados). Los `Instant` y el snapshot de
//! recursos SOLO se toman con observer: [`run`] clásico conserva el flujo y el
//! coste previos. Un panic del observer no se captura (mismo contrato que
//! [`FrameHandler`]).
//!
//! ## Semántica opt-in (macOS)
//!
//! [`run_with_options`] acepta un [`RuntimeOptions`] que puede llevar un
//! [`SemanticsHandle`](crate::semantics::SemanticsHandle) además del observer.
//! En macOS el handle se guarda en `App` y `InitialTreeRequested` proyecta el
//! árbol con ESE store compartido: las escrituras que la app haga por
//! cualquier clon del handle se ven sin reinstalar nada. Sigue siendo la
//! proyección v1 (árbol completo al activarse
//! VoiceOver; sin updates incrementales ni ruteo de `ActionRequested`). En el
//! resto de hosts el handle se acepta y se descarta: esta ola no declara
//! accesibilidad en adaptadores que no la implementan, y `run_android`
//! conserva su firma y delega en `run_android_with_options` con la política
//! Android por defecto. Sin handle se mantiene el fallback:
//! se sirve la raíz sintética y se loguea el wiring pendiente.
//!
//! ## Flujo Fase 5: ciclo de vida Android (`run_android`)
//!
//! En Android (`android-activity` vía winit 0.30, NativeActivity) el par de
//! eventos `Resumed`/`Suspended` llega MÚLTIPLES veces — arrancar, volver de
//! background — y **la superficie de wgpu muere en cada `Suspended`**: el
//! `ANativeWindow` es destruido por el sistema y con él la cola de la
//! superficie (wgpu invalida el swapchain; pintar sobre él es UB del driver).
//! El patrón canónico de los ejemplos android de winit:
//!
//! * `suspended` → `renderer = None` (soltar device+surface+pipelines
//!   COMPLETOS; re-usarlos tras la muerte del NativeWindow no es seguro) y
//!   `dirty = false` (nada que pintar en background).
//! * `resumed` → si la ventana ya existe (reanudación), RE-CREAR el renderer
//!   completo (`Option<Renderer>`); el `WidgetTree`, el input y la escena
//!   sobreviven (la UI no se reconstruye — `build_ui` ya se consumió) y el
//!   nuevo renderer re-subye todo (`uploaded_key` arranca en `None`, atlas
//!   vacío se re-rasteriza del `TextSystem`). Si es el arranque, la primera
//!   creación de siempre.
//!
//! La ventana oculta→primer present de Fase 0 funciona IGUAL en Android
//! (`with_visible(false)` y `set_visible` son no-ops del backend — la
//! NativeActivity siempre está visible — pero el guard no molesta: el primer
//! present confirma `pending_show` y sigue).
//!
//! Además, la superficie puede morir FUERA del par limpio
//! `suspended`→`resumed` (Android destruye el NativeWindow sin avisar por el
//! loop; en desktop un hotplug de monitor o un cambio de GPU invalidan el
//! swapchain): `get_current_texture` devuelve `Lost`. Según
//! [`RecoveryDecision`] `Lost` NO es fatal en NINGUNA plataforma: se suelta
//! el renderer, se re-crea al vuelo vía el helper compartido
//! ([`App::recreate_renderer`], el mismo camino de `resumed`) y el frame
//! cuenta como `Skipped` con el dirty re-marcado — con presupuesto acotado
//! ([`SURFACE_RECOVERY_BUDGET`], restaurado con cada present exitoso) para
//! no girar en un loop infinito si el sistema nunca vuelve a dar superficie;
//! agotado el presupuesto el error pasa a fatal como último recurso.
//!
//! La misma senda cubre el DEVICE perdido: antes de cada frame se consulta
//! `Renderer::device_lost()` y, si está activo, se recrea el renderer completo
//! con `EngineError::DeviceLost` (presupuesto compartido). En cambio
//! `SurfaceValidation` es un error de la APLICACIÓN (uso inválido de `wgpu`):
//! re-crear no lo cura, así que es FATAL de inmediato — antes se gastaban las
//! ocho re-creaciones del presupuesto escondiendo el bug real.
//!
//! ## Safe area (F14b)
//!
//! Los insets del sistema (cutouts de cámara, barra de navegación por
//! gestos, indicador de "home") se leen en Android vía JNI
//! ([`crate::android_insets::InsetsReader`]): `vm_as_ptr()`/`activity_as_ptr()`
//! de la `AndroidApp` proveen los punteros de la VM y la activity, y
//! `sdk_version()` el nivel de API. El reader se construye en
//! `run_android_with_options` (y por tanto en `run_android`) solo con
//! punteros: no necesita la ventana aún, pero su
//! primer `read()` adjunta el hilo a la JVM y requiere la vista de la
//! ventana, así que **la primera lectura se difiere al primer evento de
//! ventana** — no se hace de forma anticipada ni por timer.
//!
//! El store ([`crate::safe_area::SafeAreaStore`]) guarda los insets en px
//! físicos ([`SafeAreaStore::set_physical`], con el scale factor de la
//! ventana) y los expone lógicos ([`SafeAreaStore::logical`]); en error de
//! JNI se degradan a ceros y el frame sigue adelante sin safe area.
//!
//! `App` consulta `safe_area.logical()` en [`App::run_frame_handler`] y la
//! entrega como el ÚLTIMO campo de [`FrameInfo`] (`safe_area`):
//! JNI → store → `FrameInfo` en cada frame animado. Desktop nunca escribe
//! el store: `safe_area` viaja siempre a ceros y el comportamiento de
//! escritorio es idéntico al de antes de F14b.
//!
//! ## Android: edge-to-edge determinista y política de contenido
//!
//! Para evitar la DOBLE reserva (sistema + padding de la app), el motor posee
//! la ventana Android de forma determinista: `FORCE_NOT_FULLSCREEN` (barras
//! visibles) antes de mover la app al loop y, en el hilo Java, `Window.
//! setDecorFitsSystemWindows(false)` (API 30+) o los flags de LAYOUT de
//! `setSystemUiVisibility` (API 26–29, sin ocultar barras). El setup es
//! asíncrono y su resultado se comparte con el frame; si falla, no se aplican
//! márgenes de raíz (evita duplicar la reserva del sistema).
//!
//! [`crate::config::AndroidWindowPolicy`] decide el padding de contenido de la
//! raíz:
//! `SafeArea` (default) suma `safe_area` al padding base de la raíz;
//! `EdgeToEdge` no añade márgenes (contenido detrás de las barras). El IME
//! sigue en su canal independiente: la evitación automática añade al padding
//! inferior EFECTIVO `max(safe_bottom, keyboard)` (sin mutar `safe_area` ni la
//! viewport) y la app puede desactivarla con
//! [`WidgetTree::set_ime_auto_avoidance`]`(false)`.
//! Desktop no cambia: el árbol no recibe insets ni teclado automático y su
//! layout es bit-idéntico.
//!
//! ## Teclado virtual (IME): canal separado + poll por frame
//!
//! El teclado virtual es un inset del sistema, pero **no se suma a la safe
//! area**: si lo hiciera, abrir un campo de texto empujaría TODA la UI hacia
//! arriba. El lector JNI ([`crate::android_insets::InsetsReader`]) devuelve
//! dos canales ([`crate::android_insets::InsetsReading`]): `safe_area` y la
//! altura del IME. La safe area viaja como siempre en [`FrameInfo::safe_area`];
//! el teclado se publica en su canal INDEPENDIENTE del store
//! ([`SafeAreaStore::keyboard_inset`], px lógicos) y se entrega en
//! [`FrameInfo::keyboard_inset`] en cada frame. Por defecto el motor usa ese
//! valor para el padding inferior de la raíz y, solo mientras sea `> 0`, el
//! revelado one-shot del foco; la safe area NO se mueve con el IME.
//!
//! Los eventos de composición ([`WindowEvent::Ime`]) se atienden en
//! [`ApplicationHandler::window_event`]: el motor traduce el evento a
//! [`ImeEvent`] (neutralizado). Sin handler configurado (recomendado) lo
//! enruta automáticamente con [`WidgetTree::dispatch_ime`] al editor enfocado
//! con receptor IME, que además descarta `Preedit`/`Commit` tardíos de un
//! dueño anterior. Con [`EngineConfig::with_ime_handler`] se entra en el
//! **modo manual** histórico: el motor llama SOLO al [`ImeHandler`] y no a
//! `dispatch_ime`, para no aplicar un commit dos veces; el llamador decide el
//! widget (el pegamento v1 es
//! [`crate::text_field::TextField::handle_ime_event`], que comprueba el foco
//! del campo).
//!
//! Cuando el árbol cancela una composición (cambio de foco, destrucción,
//! desconexión o deshabilitación del dueño) arma un reset one-shot
//! ([`WidgetTree::take_ime_reset_request`]). En desktop, [`App::sync_ime_state`]
//! lo conserva como pendiente si el IME no está permitido o la ventana no tiene
//! foco; al recuperar el foco lo aplica (`set_ime_allowed(false)` +
//! `set_ime_allowed(true)` en el mismo frame) SOLO si sigue siendo la misma
//! sesión de edición (editor, token de sesión y serial IME). Un reset obsoleto
//! se descarta y desarma el descarte del primer `Commit` directo. Limitación:
//! winit no identifica la sesión de origen de un evento IME de escritorio; la
//! política es descartar por owner + reset.
//!
//! Para MOSTRAR/OCULTAR el teclado, el árbol guarda qué widget lo pide
//! ([`WidgetTree::set_ime_active`] / [`WidgetTree::ime_active`], señal
//! independiente del foco; los controles de texto la marcan al
//! enfocar/desenfocar) y el motor la cruza con el foco real en
//! [`should_allow_ime`]. El punto de decisión es un **poll al inicio de cada
//! frame** ([`App::sync_ime_state`]), no un evento: el foco cambia desde
//! rutas muy distintas (input, Tab, apps) y el flag del IME desde los
//! controles; consultar ambos antes de pintar es el punto único fiable. Solo
//! en TRANSICIONES se llama a `Window::set_ime_allowed` (winit 0.30 lo
//! mapea al teclado virtual en Android/iOS), con `ime_allowed_state` como
//! memoria de lo último pedido. Además, un toque en el editor ya enfocado
//! registra una re-petición ([`WidgetTree::request_ime`] /
//! [`WidgetTree::ime_request_serial`]) que hace UNA llamada extra a
//! `set_ime_allowed(true)` cuando el estado aplicado ya era `true`: es
//! *best effort* para el caso de Android, donde el sistema puede ocultar el
//! teclado sin avisar y la siguiente llamada `true` lo vuelve a mostrar
//! (winit 0.30.13 / android-activity 0.6.1 usan `SHOW_IMPLICIT`; el
//! comportamiento real depende del runtime y queda pendiente de QA en
//! dispositivo). Abrir exige además foco REAL de ventana (`Window::has_focus`):
//! `Ime::Disabled` consume el serial pendiente sin reabrir y `Focused(false)`
//! cancela la petición; con el puente Android instalado la pérdida es
//! TRANSITORIA (no termina la sesión ni oculta), y en el camino legacy oculta.
//! El teclado no se abre mientras la ventana esté sin foco. Al recuperar el
//! foco se conserva la política existente (editor enfocado en el árbol → se
//! vuelve a pedir el teclado), salvo que el usuario lo hubiera cerrado. El botón
//! "atrás" cierra el teclado sin evento en Android: se reconoce por la
//! visibilidad que publican los insets con la ventana enfocada, retira
//! `ime_active` y conserva el foco (P077). Reabrir exige un nuevo toque.
//! El área del caret para la ventana de candidatos se sincroniza en targets
//! distintos de Android después del layout; allí winit 0.30 deja
//! `set_ime_cursor_area` como no-op. QA de Android sigue siendo únicamente en
//! emulador/dispositivo API 30+ (ver la nota del módulo de insets): los tests
//! de host cubren sólo la política/scheduler pura.
//!
//! ## IME Android: puente JNI del `InputConnection` (transporte)
//!
//! Si la Activity expone `ImeNativeActivity` (protocolo v2),
//! `run_android_with_options` instala `AndroidImeBridge` antes de correr el
//! loop y `App` deja de llamar a `Window::set_ime_allowed`: la sesión, los
//! comandos y la visibilidad viajan por el puente (mailbox + jobs en el hilo
//! Java). El callback nativo solo encola y despierta con
//! [`EngineEvent::AndroidImeWake`]; el drenaje y la emisión de snapshots
//! ocurren en el hilo UI al inicio de cada frame (`poll_android_ime`), antes
//! de `sync_ime_state`. La visibilidad se aplica solo en transiciones o
//! re-peticiones (`ime_bridge_action`): `Focused(false)` es TRANSITORIO con el
//! puente instalado y NO termina la sesión ni oculta (el cierre real llega por
//! `Suspended`, `onPause` Java o blur); sin puente se oculta por la vía legacy.
//! `Suspended` termina (`Suspended`) y oculta sin destruir el puente; al
//! reanudar / recuperar foco se reabre con un `Begin` nuevo SOLO si
//! `should_allow_ime` y `Window::has_focus` siguen siendo ciertos. El teardown
//! explícito (`end_session` + `destroy`, idempotente) ocurre en
//! `ApplicationHandler::exiting` y, como red de seguridad en salidas por
//! pánico, en `Drop for App`. Sin puente (clase no compatible) todo el camino
//! legacy de winit sigue igual, frame a frame.
//!
//! ## Menú nativo de selección (W2): presenter Android
//!
//! Si la Activity expone `ActionModeNativeActivity`,
//! `run_android_with_options` instala el transporte JNI del menú nativo y su
//! presenter W1 ANTES de correr el loop (árbol/proxy/`AndroidApp` ya
//! disponibles). El callback Java solo valida token/evento/bit y encola en una
//! mailbox acotada; despierta el loop con [`EngineEvent::SelectionMenuWake`].
//! Al inicio de cada frame, ANTES del IME y del layout, `App` llama UNA vez a
//! `poll_platform_selection_menu_with_capture(&mut tree, gesto, drag_target,
//! capture_end)` (los wrappers sin `capture_end` y los de uno/cero argumentos
//! existen solo para otros callsites) y marca `dirty` si consumió un evento.
//! `gesto` es el serial del long press activo (`None` sin gesto confirmado):
//! un `Dismiss` espontáneo con el gesto vivo y la ruta que conserva IME reabre
//! el menú UNA vez por serial con token nuevo; sin gesto se conserva el
//! teardown clásico.
//! `drag_target` es el widget bajo el dedo durante el gesto táctil en curso
//! (`None` sin captura): un `Dismiss` cuyo target pertenece a los tiradores
//! del gesto activo solo libera la sesión nativa, sin teardown ni reapertura
//! (el `Ended` decide). `capture_end` es el último cierre de captura táctil
//! que publica `InputState::touch_capture_end` (`None` sin cierre): resuelve
//! el pendiente de un `DismissForDrag` aunque no llegue un evento del
//! presenter —un tap/cancel sin slop sobre el tirador reabre UNA vez con token
//! nuevo; con slop solo limpia el pendiente (el `Ended` es el dueño del
//! re-show)—. Un target/gesto ajeno o un owner muerto hace teardown
//! fail-closed. Sin `capture_end` ni `drag_target` el flujo es idéntico al
//! previo (equivalente al wrapper histórico `..._for_drag`).
//! En Android, `Focused(false)` solo cierra el gate de primer plano y
//! NO cancela la ruta de selección ACTIVA: la pérdida de foco puede ser
//! transitoria (IME). Sin una ruta de selección activa, los gestos táctiles se
//! cancelan con normalidad. Un
//! `Dismiss` real llega por Back/toque fuera o por `onPause`. `Focused(true)`
//! reabre el gate; la reconciliación del `ActionMode` (conservar o descartar
//! token/rect/mask y recrearlo si el framework lo destruyó) ocurre en el hilo
//! UI de Java, sin refresh nativo. `Suspended` sigue cancelando la ruta.
//! `Resumed` reabre el gate sin mostrar nada por sí solo.
//! `exiting`/`Drop` retiran el presenter propio y programan
//! `hideSelectionActionMode` + `enableSelectionActionMode(0)` de forma
//! idempotente. Sin clase compatible (`install` devuelve `None`) el menú
//! custom sigue siendo el camino y no se toca el IME ni el clipboard.
//!
//! ## Menú nativo de selección (W5c): presenter macOS
//!
//! En macOS, `resumed` instala `MacSelectionMenuPresenter` con la `Arc<Window>`
//! y el `EventLoopProxy` reservado por `run`, tras crear la ventana real y
//! construir la UI. W1 `show` solo difiere la petición y manda
//! [`EngineEvent::SelectionMenuWake`]; `user_event` llama al
//! `MacSelectionMenuHandle` en el hilo principal. La primera vuelta **solo
//! agenda** `openPending:` y devuelve `true` (no marca `dirty`: aún no hay
//! evento que drenar); el popup corre en una vuelta posterior del main run
//! loop, SIN `&mut App`, sin préstamos del `WidgetTree` ni del registro W1. Un
//! wake final/redundante devuelve `false` y entonces sí se marca `dirty` para
//! que `poll_platform_selection_menu` del siguiente frame drene
//! action/dismiss/show-failed. `Focused(false)` cancela la ruta y el tracking
//! (`cancelTracking`) conservando el presenter; `WindowEvent::Destroyed` lo
//! retira y `exiting`/`Drop` hacen el teardown final con el handle. Si AppKit
//! no expone `NSView`, no se instala y W1 usa engine. Android conserva su ruta
//! W2 (wake directo a `dirty`/pump).
//!
//! ## IME Android: probe de petición + watchdog con teclado visible
//!
//! Con `ImeNativeActivity`, Android avisa de cada cambio de insets
//! ([`EngineEvent::AndroidInsetsChanged`]) y el motor los relee UNA vez: no hay
//! watchdog y la obligación de petición es solo un respaldo. Lo que sigue
//! describe el camino sin ese puente.
//!
//! Evidencia de dispositivo: `set_ime_allowed` es asíncrono (`SHOW_IMPLICIT`
//! en winit 0.30.13 / android-activity 0.6.1), NativeActivity sin glue Java no
//! emite `WindowEvent::Ime` (el "atrás" que cierra el teclado NO llega al
//! motor) y winit 0.30.13 descarta `ContentRectChanged`/`InsetsChanged` cuando
//! la Activity Java no expone `hasCode`, así que tampoco hay resize/insets que
//! avisen. Por eso la UI puede seguir leyendo `keyboard_inset = 0` aunque el
//! teclado ya esté apareciendo, y un cierre por "atrás" no publica nada.
//!
//! Mecanismo Android-only con DOS fases INDEPENDIENTES (`ImeProbeState`):
//!
//! * **Obligación de petición (acotada)**: tras aplicar DE VERDAD
//!   `Window::set_ime_allowed(true|false)` —transición o re-petición `true` de
//!   [`WidgetTree::request_ime`]— se arma la confirmación de esa petición
//!   (`App::arm_ime_request`). Primera muestra a `IME_PROBE_DELAY` (200 ms) y
//!   siguientes a `IME_WATCHDOG_INTERVAL` (250 ms), hasta `IME_PROBE_SAMPLES`
//!   (4 muestras ≈ 950 ms). Una apertura termina en cuanto la lectura válida
//!   publica IME > 0 (pasa al watchdog) o al agotar el presupuesto; un cierre
//!   se confirma con un 0 válido y, si el teclado sigue visible, pasa al
//!   watchdog. Una nueva petición real REEMPLAZA la obligación anterior (no se
//!   mezclan presupuestos).
//! * **Watchdog (`IME_WATCHDOG_INTERVAL` = 250 ms)**: si el teclado está
//!   VISIBLE (`keyboard_inset > 0`), la ventana tiene foco REAL y el renderer
//!   existe, cada vencimiento relee insets y rearma el watchdog. Así se
//!   detecta el cierre por "atrás" sin evento y sin un toque nuevo: al leer
//!   `keyboard_inset = 0` se marca `dirty` (la app mueve su spacer en el frame
//!   siguiente) y el watchdog se DETIENE. Sin foco, sin renderer o con el
//!   inset a cero no se rearma.
//! * El deadline más temprano de ambas fases sólo se usa para PROGRAMAR el
//!   `WaitUntil`; consumir una fase (p. ej. un watchdog que lee 0) NO destruye
//!   la obligación de una petición pendiente.
//! * **Validez del canal**: `Unavailable` (fallo total de JNI/reader) y
//!   `Unknown` (safe area leída, canal IME sin leer) NO son un cero. La
//!   obligación reintenta de forma ACOTADA y el watchdog se detiene (no se
//!   rearma desde un canal inválido, evitando bucles); el store conserva el
//!   teclado previo. Sólo un `Known(0)` válido confirma cierre.
//! * [`ApplicationHandler::about_to_wait`] fija SIEMPRE el control flow: sin
//!   deadlines `ControlFlow::Wait` (también tras cancelar en
//!   `Focused(false)`/`Suspended`, nunca un `WaitUntil` vencido girando) y,
//!   con timer, `WaitUntil(deadline)`. No hay `Poll`. Un tick sin cambio no
//!   pide redraw; sólo una lectura con CAMBIO marca `dirty`.
//! * `Focused(true)`, `Resumed` (también con el renderer ya vivo), `Resized` y
//!   `ScaleFactorChanged` rearman la vigilancia tras una lectura VÁLIDA si el
//!   IME está visible (y `sync_android_root_insets` hace lo mismo al ingerir).
//!   `ensure` NO crea una obligación de petición desde cero ni reinicia su
//!   presupuesto: las obligaciones `Opening`/`Closing` sólo nacen de una
//!   llamada REAL a `set_ime_allowed`. La recreación del renderer rearma el
//!   watchdog si el IME sigue visible, pero una petición cancelada por el
//!   propio recovery NO se resucita (sin `fake pending`: hará falta otra
//!   petición real). `Suspended`, `Focused(false)` y la pérdida del renderer
//!   cancelan ambas fases.
//! * Observar `keyboard_inset = 0` NO llama a `set_ime_allowed` ni toca
//!   `ime_allowed_state`/`ime_request_seen`: el cierre es sólo un dato de
//!   frame. Reabrir sigue exigiendo un toque (serial nuevo de
//!   [`WidgetTree::request_ime`]) con la política existente.
//! * En API < 30 el canal del IME es cero por diseño (`Known(0)`) y el
//!   watchdog no se activa (nunca ve un inset > 0).
//!
//! ## Estado reactivo: drenaje en el hilo UI
//!
//! El [`StateRuntime`](crate::state::runtime::StateRuntime) (campo `state`
//! de [`App`]) se drena SIEMPRE en el hilo UI: cuando otro hilo encola una
//! notificación reactiva, el hook instalado en [`run`]/[`run_android`]
//! despierta el loop con [`EngineEvent::StateDrain`] vía `EventLoopProxy` y
//! [`ApplicationHandler::user_event`] drena el lote aquí — mutar el árbol
//! marca `dirty` y `about_to_wait` pide el redraw, igual que el resto del
//! motor (spec §3.3). Sin eventos en vuelo el flujo es bit-idéntico. Los
//! bindings reactivos (spec §4) se aplican al árbol en el MISMO drenaje
//! ([`crate::state::binding::drain_ui`]); los bindings son propiedad del árbol
//! y se cancelan solos al eliminarse su nodo (contrato 2D §5).

use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "android")]
use std::sync::atomic::{AtomicU8, Ordering};

use taffy::Size;

use winit::application::ApplicationHandler;
#[cfg(not(target_os = "android"))]
use winit::dpi::{LogicalPosition, LogicalSize};
#[cfg(target_os = "android")]
use winit::event::ElementState;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

#[cfg(target_os = "android")]
use crate::android_ime::AndroidImeBridge;
#[cfg(target_os = "android")]
use crate::android_insets::InsetsReader;
#[cfg(any(target_os = "android", test))]
use crate::config::AndroidWindowPolicy;
use crate::config::{
    EngineConfig, FrameHandler, FrameInfo, FrameObserver, ImeEvent, ImeHandler, PostLayoutHandler,
    ResumeHandler, RuntimeOptions,
};
use crate::error::EngineError;
use crate::input::InputState;
use crate::render_stats::{FrameReport, FrameTimings, timing_elapsed, timing_start};
use crate::renderer::{FrameOutcome, Renderer};
use crate::safe_area::SafeAreaStore;
use crate::scene::Scene;
use crate::state::cleanup::{self, UiThread};
use crate::state::runtime::{HubBinding, StateRuntime};

/// Read once; when tracing is disabled event handling has only a cached bool check.
fn ime_trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("UI_TRACE_IME").as_deref() == Some(std::ffi::OsStr::new("1"))
    })
}
#[cfg(target_os = "android")]
use crate::text_input::EndReason;
use crate::tree::{SessionCell, SharedSessionCell, WidgetId, WidgetTree};
use crate::unwind::FirstPanic;

/// Arranca el motor: abre la ventana y corre el event loop hasta que se cierra.
///
/// Bloquea el hilo actual (en macOS debe ser el main thread) hasta que el
/// usuario cierra la ventana o ocurre un error fatal de render.
pub fn run(config: EngineConfig) -> Result<(), EngineError> {
    run_with_options(config, RuntimeOptions::default())
}

/// Como [`run`], con un [`FrameObserver`] de diagnóstico (F02).
///
/// El observer se invoca en el hilo UI UNA vez por intento de frame válido
/// (presentado o saltado; nunca en errores de render), antes de
/// [`EngineConfig::on_frame`], y solo recibe [`FrameReport`]: ni el árbol ni la
/// ventana se exponen al callback.
///
/// # Coste
///
/// El snapshot de [`FrameReport::stats`] recorre los recursos vivos del
/// renderer y los timings CPU toman `Instant` en las etapas medidas. Ese coste
/// existe SOLO con observer: [`run`] no toma relojes ni construye snapshots
/// adicionales. Los timings se miden en CPU; no hay tiempos ni esperas de GPU.
///
/// # Android
///
/// La entrada Android conserva su API clásica (`run_android`, sin observer);
/// `run_android_with_options` acepta este mismo [`RuntimeOptions`]. En desktop
/// esta función usa el mismo camino que [`run`].
pub fn run_with_observer(config: EngineConfig, observer: FrameObserver) -> Result<(), EngineError> {
    run_with_options(config, RuntimeOptions::default().with_observer(observer))
}

/// Como [`run`], con opciones opt-in agrupadas en [`RuntimeOptions`].
///
/// Es el punto de entrada que compone el observer de diagnóstico y el handle
/// semántico SIN cambiar [`EngineConfig`] ni sus firmas. [`run`] delega con
/// [`RuntimeOptions::default`] y [`run_with_observer`] con un observer; el flujo
/// del event loop es el mismo en los tres casos.
///
/// # Semántica
///
/// En macOS, un [`RuntimeOptions::with_semantics`] instala el
/// [`SemanticsHandle`](crate::semantics::SemanticsHandle) en el motor: la
/// petición `InitialTreeRequested` de VoiceOver proyecta el árbol actual con ese
/// store compartido (proyección v1: árbol completo, sin updates incrementales
/// ni ruteo de acciones). En otros hosts el handle se acepta y se descarta: no
/// se declara accesibilidad donde no hay adaptador. `run_android` delega en
/// `run_android_with_options` con [`RuntimeOptions::default`].
///
/// # Coste
///
/// Sin observer no se toman relojes ni snapshots adicionales (idéntico a
/// [`run`]). Sin handle se conserva el fallback de accesibilidad previo.
pub fn run_with_options(config: EngineConfig, options: RuntimeOptions) -> Result<(), EngineError> {
    run_with_options_impl(config, options)
}

/// Cuánto se espera, ya sin ventana, a los valores de la aplicación que otro hilo está
/// destruyendo: el proceso puede terminar enseguida. En general no queda ninguno.
const DISCARD_GRACE: Duration = Duration::from_millis(250);

/// Corre el bucle de la aplicación. Mientras dura, lo que los recursos dejen de usar en
/// este hilo lo destruye otro.
fn run_as_ui_thread<R>(run: impl FnOnce() -> R) -> R {
    let ui = UiThread::enter();
    let result = run();
    drop(ui);
    cleanup::settle(DISCARD_GRACE);
    result
}

/// Implementación compartida: mueve las opciones al estado de [`App`] y corre
/// el loop; no altera el camino del event loop.
fn run_with_options_impl(config: EngineConfig, options: RuntimeOptions) -> Result<(), EngineError> {
    // Con user event: el loop puede despertarse desde cualquier hilo vía el
    // `EventLoopProxy` que viaja dentro del hook reactivo (`set_wake` más
    // abajo). Sin eventos de usuario en vuelo el flujo es el clásico.
    let event_loop = EventLoop::<EngineEvent>::with_user_event().build()?;
    // Render EVENT-DRIVEN: el loop duerme en `Wait` y solo despierta con un
    // evento de ventana o un redraw explícito (`App::dirty`). Renderizar en
    // `Poll` sin eventos consume ~100% CPU aunque la ventana esté quieta.
    event_loop.set_control_flow(ControlFlow::Wait);

    // R03 §A.7: liga el hub por defecto a esta `App` en el hilo del event
    // loop ANTES de construir la `App` (una `App` por proceso, D-R03-15). Si
    // ya hay otra ligadura viva se rechaza con `StateHubInUse` sin crear
    // ventana ni superficie. Cualquier error posterior suelta la guarda por
    // `Drop` (rollback).
    let binding = StateRuntime::new()
        .bind_current_thread()
        .map_err(|_| EngineError::StateHubInUse)?;

    // Sin canales opt-in se conserva el constructor legacy (`App::new`, también
    // usado por Android/tests); con opciones se mueven al estado interno. En
    // ambos casos el flujo del event loop es el mismo.
    let mut app = if options.is_empty() {
        App::new(config)
    } else {
        App::new_with_options(config, options)
    };
    // Proxy de eventos de usuario (Clone + Send): vive dentro del hook de
    // despertar del runtime reactivo, que se dispara en el hilo que encola
    // la notificación. `let _ =` deliberado: si el loop ya cerró no hay
    // nada que hacer (no queda nadie que drene); el error se ignora.
    let proxy = event_loop.create_proxy();
    // Accesibilidad (macOS y Windows): `resumed` solo recibe `&ActiveEventLoop`, que no
    // puede crear proxies, y el adaptador AccessKit exige uno. Se reserva un
    // clon aquí y `resumed` lo consume al construir el adaptador (con la
    // ventana todavía oculta).
    #[cfg(any(windows, target_os = "macos"))]
    {
        app.a11y_proxy = Some(proxy.clone());
        // Proxy del presenter de selección macOS: `resumed` no puede crear
        // proxies y `MacSelectionMenuPresenter::new` exige uno.
        #[cfg(target_os = "macos")]
        {
            app.mac_selection_menu_proxy = Some(proxy.clone());
        }
    }
    binding.install_wake(Arc::new(move || {
        let _ = proxy.send_event(EngineEvent::StateDrain);
    }));
    // La guarda entra en la `App`: `exiting`/`Drop` desligan (idempotente).
    app.hub_binding = Some(binding);
    let loop_result = run_as_ui_thread(|| event_loop.run_app(&mut app));

    // Un error interno de render manda: es más informativo que el estado del loop.
    // `take()` (no mover el campo): `App` implementa `Drop` para el teardown
    // del puente IME Android y un campo de un tipo con `Drop` no se puede mover.
    if let Some(err) = app.fatal.take() {
        return Err(err);
    }
    loop_result?;
    Ok(())
}

/// Arranca el motor EN ANDROID desde la `NativeActivity` (Fase 5).
///
/// # Contrato
///
/// * `app` es el `AndroidApp` que el glue de `android-activity` 0.6 (re-
///   exportado por winit como `winit::platform::android::activity`) entrega
///   al símbolo `android_main` del cdylib (ver `demo/src/lib.rs` — NO hay
///   macro `android_main!` en android-activity 0.6: el glue declara
///   `extern "Rust" { fn android_main(app) }` y localiza el símbolo sin
///   manglar que la app exporta con `#[unsafe(no_mangle)]`).
/// * La feature `android-native-activity` de winit debe estar activa para
///   el target android (se activa en `demo/Cargo.toml`, solo en el target;
///   la unificación de features la propaga al winit del engine — misma
///   versión exacta en el lock). La dependencia directa de
///   `android-activity` está PROHIBIDA por diseño: dos versiones del glue
///   en un binario rompen el link (`android_main` sería ambiguo).
///
/// # Qué hace
///
/// Igual que [`run`] pero construyendo el event loop con
/// `EventLoopBuilderExtAndroid::with_android_app` (en Android el `AndroidApp`
/// NO es estado global: hay que asociarlo ANTES de `build`). El ciclo de
/// vida (suspend/resume con re-creación de superficie, ver la doc del
/// módulo) lo implementa [`App`] via `ApplicationHandler::resumed` /
/// `ApplicationHandler::suspended`, que winit Android emite por cada
/// `InitWindow`/`TerminateWindow` del glue.
///
/// `ControlFlow::Wait` funciona igual que en desktop: el loop duerme en
/// `poll_events` del glue y el waker de `request_redraw` lo despierta —
/// 0% CPU con la app quieta, también en Android.
///
/// Animación (F11): comparte el mismo [`App`] que desktop, así que el
/// handler `on_frame` encadena redraws vía `request_redraw` (el waker del
/// loop lo despierta aquí también). Animación v1: desktop garantizado,
/// Android best-effort — el backend entrega `RedrawRequested` igual y el
/// kick de arranque corre en el primer `resumed`, pero cada `Suspended`
/// mata la superficie y resetea `frame_last`: mientras no hay superficie la
/// animación queda congelada y al reanudar el dt parte de cero.
///
/// # Errores
///
/// Un error fatal de render (o de creación del loop) se devuelve al final;
/// en Android el motor registra el error en logcat, pide `Activity.finish()` y
/// retorna cuando la Activity ya recibió `onDestroy`. El proceso no se termina.
#[cfg(target_os = "android")]
pub fn run_android(
    app: winit::platform::android::activity::AndroidApp,
    config: EngineConfig,
) -> Result<(), EngineError> {
    run_android_with_options(config, app, RuntimeOptions::default())
}

/// Como [`run_android_with_options`], pero construye la configuración DENTRO
/// del motor. Es la forma recomendada para `android_main`:
///
/// ```ignore
/// engine::run_android_with(app, engine::RuntimeOptions::default(), ui::demo_config)
/// ```
///
/// Un panic de `build` queda contenido como cualquier otro (ver "Panics" en
/// [`run_android_with_options`]). Con las otras dos funciones, la configuración
/// se construye antes de entrar en el motor y su panic escapa de
/// `android_main`. Además, `build` ya puede usar `storage_dir`, y no se ejecuta
/// en una Activity que solo espera a que termine la anterior.
#[cfg(target_os = "android")]
pub fn run_android_with(
    app: winit::platform::android::activity::AndroidApp,
    options: RuntimeOptions,
    build: impl FnOnce() -> EngineConfig,
) -> Result<(), EngineError> {
    use crate::android_close::Begin;
    use crate::android_panic::contain;

    let host = app.clone();
    let turn = match crate::android_close::begin(&host) {
        Begin::Start(turn) => turn,
        // La Activity ya recibió `Destroy` sin llegar a tener motor.
        Begin::Finished => return Ok(()),
        Begin::Rejected(previous) => {
            eprintln!("[android-close] gen={previous} still in use; new Activity closed");
            return Err(EngineError::EventLoop(
                winit::error::EventLoopError::RecreationAttempt,
            ));
        }
    };
    // Fuera de la frontera: sobrevive al unwinding.
    let destroyed = std::cell::Cell::new(false);
    let result = contain("arranque", || {
        run_android_generation(build, app, options, turn.id(), &destroyed)
    })
    .unwrap_or_else(|panic| {
        eprintln!("[android-panic] gen={} {panic}", turn.id());
        let discarded = crate::state::persistence::discard_uncaptured();
        eprintln!("[android-panic] unsaved states discarded={discarded}");
        Err(EngineError::Panicked(panic.to_string()))
    });
    if !destroyed.get() {
        // El `EventLoop` no existe o ya se soltó: esta es la única lectura de
        // eventos de la `AndroidApp`.
        if let Err(err) = &result {
            eprintln!("[android-close] init error: {err}");
        }
        if result.is_err() {
            crate::android_close::mark_unusable(turn.id());
        }
        crate::android_close::mark_closing(turn.id());
        crate::android_close::close_without_loop(&host);
    }
    drop(turn);
    eprintln!(
        "[android-close] android_main returns ts_ms={}",
        unix_millis(SystemTime::now())
    );
    result
}

/// Arranca el motor EN ANDROID con [`RuntimeOptions`] (Fase 5 + política
/// Android).
///
/// Es el punto de entrada nuevo para Android: mismo event loop y ciclo de vida
/// que [`run_android`], pero acepta las opciones opt-in (observer,
/// semántica —aceptada y descartada en este host— y
/// [`AndroidWindowPolicy`]). El orden `(config, app, options)` es coherente
/// con [`run_with_options`] (`config`, `options`); [`run_android`] conserva su
/// firma `(app, config)` y delega aquí con [`RuntimeOptions::default`].
///
/// # Ventana edge-to-edge determinista
///
/// El motor configura SIEMPRE la ventana Android igual, sin importar la
/// política:
///
/// 1. `AndroidApp::set_window_flags(FORCE_NOT_FULLSCREEN, FULLSCREEN)` (antes
///    de mover la app al event loop): las barras del sistema quedan
///    VISIBLES (sin modo inmersivo) y el flag se aplica de forma determinista.
/// 2. Ya con la app movida, un callback en el hilo Java
///    (`run_on_java_main_thread`) pide:
///    * API 30+ → `Window.setDecorFitsSystemWindows(false)`;
///    * API 26–29 → `View.setSystemUiVisibility(0x700)` (flags SOLO de
///      layout: stable + layout-fullscreen + layout-hide-navigation, **sin**
///      HIDE_NAVIGATION/FULLSCREEN inmersivos).
///
/// Así el sistema NO reserva las barras por su cuenta y el motor decide de
/// forma única quién aplica los márgenes: [`AndroidWindowPolicy::SafeArea`]
/// (default) los aplica como padding de contenido de la raíz;
/// [`AndroidWindowPolicy::EdgeToEdge`] no añade márgenes. El setup es
/// ASÍNCRONO: hasta que el callback publique `Ready`, el frame no aplica
/// márgenes (no se duplica la reserva); si falla, se degrada a cero. La
/// primera lectura de insets distintos de cero se *pollea* en redraws
/// posteriores (presupuesto acotado) para no tratar un cero transitorio como
/// definitivo.
///
/// # Teclado virtual (IME)
///
/// El IME va por su canal independiente ([`FrameInfo::keyboard_inset`]) y
/// NUNCA forma parte de los márgenes de safe area. Por defecto, el motor aplica
/// además la evitación automática en la raíz: el padding efectivo inferior es
/// `base + max(safe_area.bottom, keyboard_inset)` (no la suma) y, solo con
/// `keyboard_inset > 0`, un one-shot revela el foco dentro de su ancestro
/// scrolleable más cercano. La viewport lógica y `safe_area` NO se mutan. Un
/// consumidor que ya reserva espacio por su cuenta (p. ej.
/// `ui::ime::KeyboardAvoidance`, que lo desactiva en su primer `update`) o que
/// depende de `adjustResize`/`ViewportResize` debe llamar a
/// [`WidgetTree::set_ime_auto_avoidance`]`(false)` y tomar el control sin doble
/// reserva; en desktop esta evitación no tiene efecto.
///
/// # Persistencia y errores
///
/// Igual que [`run_android`]: fija la base de `storage_dir` antes de construir
/// el loop y devuelve el primer error fatal al llamador (`android_main`).
///
/// # Cierre
///
/// Esta función retorna SIEMPRE después de `Destroy`, con éxito o con error:
/// retornar antes rompe el contrato de `android-activity`. Un Back sin
/// consumidor o un error fatal piden `Activity.finish()`; el motor no termina
/// el proceso. Android puede conservarlo, así que los `static` de la app
/// sobreviven a un cierre por Back, igual que a `recreate()`.
///
/// Si la Activity se reabre antes de que la anterior reciba `onDestroy`, la
/// nueva espera a que esa termine y se recrea. Solo una Activity tiene el motor:
/// si Android crea otra instancia de la MISMA clase mientras está en uso, sus
/// intents pasan a la que lo tiene, que vuelve al frente, y la nueva se cierra
/// (`Ok`). Si la que lo tiene está en la task de otra app no puede volver al
/// frente: se cierra y la nueva toma el motor. Una Activity del motor de otra
/// clase se cierra con `EventLoopError::RecreationAttempt`.
///
/// # Panics
///
/// Un panic del motor o de un callback de la app no llega a `android_main`: se
/// registra, la generación deja de usarse, se cierra la Activity y, tras
/// `Destroy`, se devuelve [`EngineError::Panicked`]. Se publican los guardados
/// que ya estaban en el worker; los cambios que no habían llegado a él se
/// descartan, porque el callback interrumpido pudo dejarlos a medias. La
/// siguiente apertura empieza de cero, pero los `static` de la app conservan lo
/// que tuvieran.
///
/// `config` se construye antes de entrar aquí, fuera de esa protección: usar
/// [`run_android_with`]. Un panic dentro de un `Drop` durante otro panic
/// termina el proceso: Rust no permite contenerlo.
#[cfg(target_os = "android")]
pub fn run_android_with_options(
    config: EngineConfig,
    app: winit::platform::android::activity::AndroidApp,
    options: RuntimeOptions,
) -> Result<(), EngineError> {
    run_android_with(app, options, move || config)
}

/// Una generación del motor: un `EventLoop` y una [`App`] sobre `app`.
///
/// `destroyed` pasa a `true` en cuanto se conoce `Destroy`, también si después
/// hay un panic. Al retornar no queda ningún `EventLoop` vivo.
#[cfg(target_os = "android")]
fn run_android_generation(
    build: impl FnOnce() -> EngineConfig,
    app: winit::platform::android::activity::AndroidApp,
    options: RuntimeOptions,
    generation: u64,
    destroyed: &std::cell::Cell<bool>,
) -> Result<(), EngineError> {
    use winit::platform::android::EventLoopBuilderExtAndroid as _;
    use winit::platform::android::activity::WindowManagerFlags;

    // 1) Barras visibles de forma determinista ANTES de mover la app al
    // event loop (la llamada es thread-safe y asíncrona). `FORCE_NOT_FULLSCREEN`
    // limpia el modo inmersivo; el sistema puede seguir reservando las barras
    // hasta que el setup JNI de abajo pida edge-to-edge.
    app.set_window_flags(
        WindowManagerFlags::FORCE_NOT_FULLSCREEN,
        WindowManagerFlags::FULLSCREEN,
    );

    // Persistencia (F16): fija la base Android de `storage_dir` ANTES de
    // construir el event loop, para que cualquier `storage_dir()` de la app
    // (p. ej. al configurar `persist`) ya la encuentre. `internal_data_path`
    // (android-activity 0.6) es `<filesDir>` — el sistema NO limpia esa
    // carpeta; a diferencia de `cache/` (a donde apunta `temp_dir()`, y que
    // borraba los datos de demo15). Si la ruta no está disponible, NO se
    // fija la base: `storage_dir` devolverá su `NotSupported` documentado.
    if let Some(files_dir) = app.internal_data_path() {
        crate::storage::set_android_base(files_dir);
    } else {
        eprintln!(
            "[engine/storage] internal_data_path() es None: storage_dir devolverá \
             NotSupported hasta que la app provea una base"
        );
    }

    // Código de la app: con la base de `storage_dir` ya fijada.
    let config = build();
    // Estilo de barras pedido por la config/API runtime: se captura aquí
    // (Copy) porque `config` se mueve a la `App` y el job del hilo Java lo
    // necesita para resolver `Auto`.
    let options = match config.android_window_policy {
        Some(policy) => options.with_android_window_policy(policy),
        None => options,
    };
    let initial_clear_color = config.clear_color;
    let initial_system_bar_style = config.system_bar_style;

    // F14b: lector de insets vía JNI. Solo punteros de la VM y la activity
    // (no hacen falta la ventana ni la superficie: el primer `read()` se
    // difiere al primer evento de ventana, que es lo que adjunta el hilo a
    // la JVM y requiere la vista existente).
    // `sdk_version()` enlaza con `__system_property_read_callback`: se consulta
    // UNA sola vez aquí y el valor se reusa en el reader, en el setup y en el
    // frame (guardado en `App`) para no arrastrar ese símbolo al bin.
    let sdk_version = winit::platform::android::activity::AndroidApp::sdk_version();
    let insets_reader = InsetsReader::new(app.vm_as_ptr(), app.activity_as_ptr(), sdk_version);

    // Estado compartido con el callback JNI. El callback tiene que ejecutarse
    // en el hilo Java de la UI, así que se conserva un CLON de la app (Send +
    // Sync, misma actividad) y se mueve al closure.
    let callback_app = app.clone();
    // Clon para el puente IME: `with_android_app(app)` MUEVE el original al
    // builder, así que la copia debe tomarse antes. `AndroidImeBridge::install`
    // la consume y su detección es síncrona (solo introspección JNI).
    let ime_app = app.clone();
    // Clon para el puente de intents (TAREA 012-B): el job Java de registro y
    // el de cierre lo retienen; debe tomarse antes de `with_android_app(app)`.
    let intent_app = app.clone();
    // Clon para el presenter del menú nativo de selección (W2): la detección
    // es síncrona (introspección) y la instalación conserva el clon para los
    // jobs Java. Debe tomarse antes de `with_android_app(app)`.
    let action_mode_app = app.clone();
    // Clon para el backend de clipboard: `install` retiene la `AndroidApp`
    // (mantiene vivo el global ref de la Activity) y también hay que tomarlo
    // ANTES de que `with_android_app(app)` consuma el original. Instalar no
    // toca Java: sólo guarda el clon con el gate cerrado. El guard vive en un
    // local hasta que exista la `App`; si el loop no llega a construirse, el
    // `Drop` del guard limpia la instalación.
    let clipboard_app = app.clone();
    let clipboard_guard = crate::android_clipboard::install(clipboard_app);
    // Clon para el frame Android: programa los cambios de contraste de las
    // barras del sistema en el hilo Java. Debe tomarse antes de
    // `with_android_app(app)` (que MUEVE el original al builder).
    let system_bar_app = app.clone();
    let setup_state = Arc::new(AtomicU8::new(ANDROID_SETUP_PENDING));

    // Con user event, igual que en desktop: el hook reactivo despertará el
    // loop vía `EventLoopProxy` (ver `run`). El trait
    // `EventLoopBuilderExtAndroid` añade `with_android_app` al builder tipado.
    #[cfg(feature = "qa-fault-injection")]
    if crate::qa_faults::take(crate::qa_faults::Fault::Init) {
        return Err(EngineError::NoAdapter);
    }
    #[cfg(feature = "qa-fault-injection")]
    crate::qa_faults::panic_if(crate::qa_faults::Fault::PanicInit);
    #[allow(unused_mut)]
    let mut event_loop = EventLoop::<EngineEvent>::with_user_event()
        .with_android_app(app)
        .build()?;
    event_loop.set_control_flow(ControlFlow::Wait);

    // R03 §A.7: misma ligadura que en desktop, también antes de construir la
    // `App`; en Android el hilo del event loop cambia al recrear la Activity,
    // y ligar/desligar está permitido en cualquier hilo.
    let binding = StateRuntime::new()
        .bind_current_thread()
        .map_err(|_| EngineError::StateHubInUse)?;

    let mut app_state = if options.is_empty() {
        App::new(config)
    } else {
        App::new_with_options(config, options)
    };
    app_state.insets_reader = Some(insets_reader);
    app_state.android_setup_state = Some(Arc::clone(&setup_state));
    app_state.android_app = Some(system_bar_app);
    app_state.android_sdk_version = sdk_version;
    app_state.android_generation = generation;
    connect_saved_state(&mut event_loop, &app_state.saved_state, generation);
    // Creación Android: ya hay `AndroidApp`, así que la preferencia del
    // sistema puede consultarse (un override por entorno sigue ganando).
    app_state.refresh_reduced_motion_preference();
    // Clipboard JNI: el guard de la instalación (hecha antes de mover la
    // `AndroidApp` al builder) queda en la App antes de correr el loop. El
    // teardown vive en `exiting`/`Drop` y el gate queda cerrado hasta un
    // `Focused(true)` real.
    app_state.android_clipboard = Some(clipboard_guard);

    // Proxy de eventos de usuario (Clone + Send): despierta el loop desde el
    // hook reactivo y desde el callback de setup JNI.
    let proxy = event_loop.create_proxy();
    #[cfg(feature = "a11y-android")]
    {
        app_state.android_a11y_proxy = Some(proxy.clone());
    }
    // Clon para el wake del puente IME: el original se MUEVE al hook reactivo
    // de abajo. El callback nativo de Java despierta con
    // `EngineEvent::AndroidImeWake`; el drenaje real ocurre en el frame.
    let ime_proxy = proxy.clone();
    // Wake del menú nativo de selección: separado del IME para no mezclar
    // drenajes; solo despierta el loop con `SelectionMenuWake`.
    let action_mode_proxy = proxy.clone();
    // Wake del puente de intents: solo despierta el loop; la entrega corre en
    // `user_event` (hilo UI), nunca en el callback nativo.
    let intent_proxy = proxy.clone();
    // BACK de Android 13+: el callback Java solo envía el evento.
    let back_proxy = proxy.clone();
    app_state.platform_back = Some(crate::android_platform_back::install(
        &intent_app,
        move || {
            back_proxy
                .send_event(EngineEvent::AndroidPlatformBack)
                .is_ok()
        },
    ));
    // Insets: la vista del motor avisa de cada despacho de Android.
    let insets_proxy = proxy.clone();
    let insets_signal = Arc::clone(&app_state.insets_signal);
    app_state.insets_receiver = Some(crate::android_insets_events::install(
        &intent_app,
        move || {
            !insets_signal.raise()
                || insets_proxy
                    .send_event(EngineEvent::AndroidInsetsChanged)
                    .is_ok()
        },
    ));
    {
        let setup_proxy = proxy.clone();
        let state = Arc::clone(&setup_state);
        // El receptor del método (`runner_app`) y la app capturada por el
        // closure (`callback_app`) son clones DISTINTOS: llamar a
        // `run_on_java_main_thread` toma prestado el receptor mientras el
        // argumento `move` ya mueve la otra copia. Mezclarlos daría E0505.
        let runner_app = callback_app.clone();
        runner_app.run_on_java_main_thread(Box::new(move || {
            let ok = crate::android_insets::apply_edge_to_edge(
                callback_app.vm_as_ptr(),
                callback_app.activity_as_ptr(),
                sdk_version,
            );
            // Contraste inicial: en el MISMO job, justo después de configurar
            // edge-to-edge. La API runtime (`set_system_bar_style`) ya pudo
            // sobrescribir el estilo de la config; `requested` resuelve ese
            // caso y `resolve` deriva `Auto` del clear color.
            let style = crate::system_bar::resolve(
                crate::system_bar::requested(initial_system_bar_style),
                initial_clear_color,
            );
            let _ = crate::android_insets::apply_system_bar_style(
                callback_app.vm_as_ptr(),
                callback_app.activity_as_ptr(),
                sdk_version,
                style,
            );
            let next = if ok {
                ANDROID_SETUP_READY
            } else {
                ANDROID_SETUP_FAILED
            };
            // Sólo la PRIMERA transición desde `Pending` gana: un callback
            // tardío no puede pisar un `Failed` ya decidido por timeout (ni
            // viceversa). Publicar con Release empareja con Acquire en el
            // frame.
            let _ = state.compare_exchange(
                ANDROID_SETUP_PENDING,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            // Despierta el loop para que el siguiente frame lea los insets
            // ya con el setup aplicado (sin esperar a un evento del sistema).
            let _ = setup_proxy.send_event(EngineEvent::AndroidWindowSetupDone);
        }));
    }
    binding.install_wake(Arc::new(move || {
        let _ = proxy.send_event(EngineEvent::StateDrain);
    }));
    app_state.hub_binding = Some(binding);
    // Puente IME (transporte JNI del protocolo `text_input`): se instala UNA
    // vez por proceso si la Activity expone `ImeNativeActivity` compatible.
    // Sin él (`None`) se conserva el camino legacy de `Window::set_ime_allowed`.
    // El `wake` solo envía el evento de usuario: nunca toca el árbol ni Java
    // desde el callback nativo. `install` no bloquea; el registro/enable se
    // programa en el hilo Java.
    let ime_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = ime_proxy.send_event(EngineEvent::AndroidImeWake);
    });
    app_state.android_ime = AndroidImeBridge::install(ime_app, ime_wake);
    // Menú nativo de selección (W2): se instala UNA vez si la Activity expone
    // `ActionModeNativeActivity`. El presenter W1 vive en el thread-local del
    // hilo UI y el guard en la App; sin clase compatible no se instala nada y
    // el menú custom sigue siendo el camino. El wake no transporta payload.
    let action_mode_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = action_mode_proxy.send_event(EngineEvent::SelectionMenuWake);
    });
    app_state.install_android_action_mode(action_mode_app, action_mode_wake);
    // Puente de intents (TAREA 012-B): publica esta generación en el router y
    // programa en el hilo Java el registro del nativo y `enableIntentBridge`,
    // que entrega el intent de arranque guardado por Java. No bloquea.
    let intent_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = intent_proxy.send_event(EngineEvent::AndroidIntentWake);
    });
    app_state
        .android_intents
        .attach(crate::android_intent::jni_bridge::install(
            intent_app,
            generation,
            intent_wake,
        ));
    let mut contained = ContainedApp {
        app: app_state,
        destroyed,
    };
    let loop_result = run_as_ui_thread(|| event_loop.run_app(&mut contained));
    // Un error interno manda (mismo criterio que `run_with_options_impl`).
    if let Some(err) = contained.finish() {
        return Err(err);
    }
    loop_result?;
    Ok(())
}

/// Conecta el estado guardado de la Activity con el host de la generación.
///
/// Los bytes no se registran nunca; solo tamaños y tiempos.
#[cfg(target_os = "android")]
fn connect_saved_state(
    event_loop: &mut EventLoop<EngineEvent>,
    host: &crate::saved_state::SavedStateHost,
    generation: u64,
) {
    use winit::platform::android::EventLoopExtAndroid as _;
    let (restored, saving) = (host.clone(), host.clone());
    event_loop.set_saved_state_handlers(
        Box::new(move |state| {
            eprintln!(
                "[saved-state] gen={generation} restored bytes={}",
                state.as_ref().map_or(0, Vec::len)
            );
            restored.deliver(state);
        }),
        Box::new(move || {
            let started = Instant::now();
            let reply = saving.save();
            let stats = saving.stats();
            eprintln!(
                "[saved-state] gen={generation} save bytes={} handler_us={} total_us={}",
                reply
                    .as_ref()
                    .map_or_else(|| "kept".to_owned(), |b| b.len().to_string()),
                stats.last_save.as_micros(),
                started.elapsed().as_micros()
            );
            reply
        }),
    );
}

/// Frontera de contención entre winit y la [`App`] (ver
/// [`crate::android_panic`]).
///
/// Cada callback corre contenido. Tras un panic, la `App` queda en cuarentena:
/// los eventos siguen llegando aquí, pero solo se atiende el cierre.
#[cfg(any(target_os = "android", test))]
struct ContainedApp<'a> {
    app: App,
    /// Se marca antes de ejecutar el cierre: un panic allí no hace esperar un
    /// segundo `Destroy`.
    destroyed: &'a std::cell::Cell<bool>,
}

#[cfg(any(target_os = "android", test))]
impl ContainedApp<'_> {
    /// Ejecuta un callback de la `App`; un panic la pone en cuarentena.
    fn run(&mut self, phase: &'static str, callback: impl FnOnce(&mut App)) {
        let app = &mut self.app;
        if let Err(panic) = crate::android_panic::contain(phase, || callback(app)) {
            app.quarantine(&panic);
        }
    }

    /// Como [`Self::run`], pero no hace nada en cuarentena.
    fn run_healthy(&mut self, phase: &'static str, callback: impl FnOnce(&mut App)) {
        if !self.app.quarantined {
            self.run(phase, callback);
        }
    }

    /// Suelta la `App` tras el loop y devuelve su error fatal.
    ///
    /// Soltar el árbol ejecuta código de la app (destructores, limpiezas de
    /// `Scope`). Es necesario también en cuarentena: sus suscripciones no
    /// pueden sobrevivir a la generación siguiente.
    fn finish(self) -> Option<EngineError> {
        let mut app = self.app;
        let generation = app.generation();
        let fatal = app.fatal.take();
        match crate::android_panic::contain("drop", move || drop(app)) {
            Ok(()) => fatal,
            Err(panic) => {
                eprintln!("[android-panic] gen={generation} {panic}");
                Some(fatal.unwrap_or_else(|| EngineError::Panicked(panic.to_string())))
            }
        }
    }
}

#[cfg(target_os = "android")]
impl ApplicationHandler<EngineEvent> for ContainedApp<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // En cuarentena solo reintenta `finish()`.
        self.run("resumed", |app| app.resumed(event_loop));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        // La pérdida de foco toca el árbol; en cuarentena no hay nada que
        // cerrar. Lo demás solo reintenta `finish()`.
        if self.app.quarantined && matches!(event, WindowEvent::Focused(false)) {
            return;
        }
        let phase = match &event {
            WindowEvent::RedrawRequested => "frame",
            WindowEvent::Touch(_) => "touch",
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) => "keyboard",
            _ => "window_event",
        };
        self.run(phase, |app| app.window_event(event_loop, window_id, event));
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: EngineEvent) {
        // El handler de intents es código de la app: su panic se informa con
        // su propia fase.
        let phase = match &event {
            EngineEvent::AndroidIntentWake => "android_intent",
            // Como la tecla: en cuarentena solo reintenta `finish()`.
            EngineEvent::AndroidPlatformBack => {
                return self.run("back", |app| app.user_event(event_loop, event));
            }
            _ => "user_event",
        };
        self.run_healthy(phase, |app| app.user_event(event_loop, event));
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // winit procesa `Destroy` y aún ejecuta esta vuelta antes de
        // `exiting`.
        if event_loop.exiting() {
            self.destroyed.set(true);
        }
        self.run("about_to_wait", |app| app.about_to_wait(event_loop));
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.run_healthy("suspended", |app| app.suspended(event_loop));
        if self.app.quarantined {
            self.run("suspended", App::suspend_quarantined);
        }
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.destroyed.set(true);
        self.run_healthy("exiting", |app| app.exiting(event_loop));
        if self.app.quarantined {
            self.run("exiting", App::exit_quarantined);
        }
    }
}

/// ¿Cerrar la app termina el event loop directamente?
///
/// En Android no: `android_main` debe atender eventos hasta `Destroy` (ver
/// [`crate::android_close`]); el cierre pide `Activity.finish()`.
const EXIT_LOOP_ON_CLOSE: bool = cfg!(not(target_os = "android"));

/// Reintentos acotados del primer frame mientras la ventana sigue oculta.
///
/// Si la superficie no entrega textura (`Timeout`/`Occluded`/`Outdated`) con
/// la ventana aún invisible, se re-marca `dirty` para reintentar el present;
/// agotados los intentos se muestra la ventana igualmente ([`App::pending_show`]):
/// es preferible un posible flash de un frame a una ventana que nunca llega a
/// verse. Incluso en Metal/macOS el primer acquire puede devolver `Skipped`; cubre el fallback 8.
const FIRST_SHOW_MAX_ATTEMPTS: u32 = 8;

/// Plazo total del cierre de la sesión de tareas de una `App`.
///
/// Se usa una sola vez en [`ApplicationHandler::exiting`] o en [`Drop`]: al
/// cerrar la App se cancelan sus tareas sin esperar a ninguna (TAREA 010-C):
/// antes se esperaba hasta 1 s y una tarea no cooperativa bloqueaba ese tiempo
/// el `onDestroy` de Android. Las que siguen corriendo quedan como
/// `still_running` y el pool informa su fin más tarde. El cierre es
/// idempotente. Solo se paga si la sesión llegó a abrirse (apertura perezosa,
/// R-1). La sesión headless no se toca (I-31).
const APP_SESSION_CLOSE_DEADLINE: Duration = Duration::ZERO;

/// Milisegundos UNIX para correlacionar los logs de cierre R03-B7.
///
/// Un reloj anterior a la época (imposible en la práctica) se reporta como
/// `0` en lugar de entrar en pánico dentro de un cierre.
fn unix_millis(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// Estado del setup JNI de la ventana Android (edge-to-edge determinista).
///
/// El setup corre ASÍNCRONO en el hilo Java de la UI
/// (`AndroidApp::run_on_java_main_thread`), así que el hilo del event loop no
/// puede asumir que ya se aplicó. El callback publica el resultado en un
/// `AtomicU8` compartido y despierta el loop con un evento de usuario; hasta
/// entonces la política NO aplica márgenes de raíz (no se puede saber si el
/// sistema sigue reservando las barras). Si el setup falla, se degrada a cero
/// para evitar la doble reserva.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AndroidSetupState {
    /// El callback aún no publicó resultado.
    Pending,
    /// `setDecorFitsSystemWindows(false)` / flags legacy aplicados.
    Ready,
    /// El setup falló (método ausente, excepción, punteros nulos…).
    Failed,
}

#[cfg(target_os = "android")]
const ANDROID_SETUP_PENDING: u8 = 0;
#[cfg(target_os = "android")]
const ANDROID_SETUP_READY: u8 = 1;
#[cfg(target_os = "android")]
const ANDROID_SETUP_FAILED: u8 = 2;

#[cfg(target_os = "android")]
impl AndroidSetupState {
    /// Lee el estado atómico publicado por el callback JNI.
    fn from_atomic(value: u8) -> Self {
        match value {
            ANDROID_SETUP_READY => Self::Ready,
            ANDROID_SETUP_FAILED => Self::Failed,
            _ => Self::Pending,
        }
    }
}

/// Presupuesto de frames de convergencia para el PRIMER inset distinto de
/// cero.
///
/// Tras el setup, la primera lectura de `WindowInsets` puede devolver ceros
/// (el decor aún no ha aplicado el nuevo modo de layout). Ese cero es
/// diagnóstico, no una promesa: mientras no se haya visto un inset real se
/// pide un redraw adicional (acotado por este presupuesto) para converger. El
/// evento `AndroidWindowSetupDone` también despierta el loop. Si el setup sigue
/// `Pending` al agotarse, el motor reclama `Failed` de forma atómica (una sola
/// vez), emite diagnóstico y aplica cero márgenes para no duplicar la reserva
/// del sistema.
#[cfg(any(target_os = "android", test))]
const ANDROID_INSETS_PROBE_BUDGET: u32 = 32;

/// Acción pura al agotar/renovar el presupuesto de convergencia del setup
/// Android pendiente.
///
/// Se extrae para testear en host la política de timeout sin JNI ni event
/// loop:
///
/// * `probe_remaining > 0` → [`AndroidPendingAction::ProbeAgain`].
/// * `probe_remaining == 0` → [`AndroidPendingAction::ClaimFailure`] (el
///   llamador intenta el CAS atómico `Pending → Failed`).
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AndroidPendingAction {
    /// Quedan frames: seguir pidiendo redraw sin tocar márgenes.
    ProbeAgain,
    /// Agotado: reclamar el fallo (una sola vez, vía CAS).
    ClaimFailure,
}

#[cfg(any(target_os = "android", test))]
#[must_use]
fn android_pending_action(probe_remaining: u32) -> AndroidPendingAction {
    if probe_remaining > 0 {
        AndroidPendingAction::ProbeAgain
    } else {
        AndroidPendingAction::ClaimFailure
    }
}

/// Insets de contenido de raíz que corresponde aplicar según política y
/// estado del setup Android.
///
/// Función PURA (testeable en host):
///
/// * `Pending` → `None`: no se toca el árbol (no se sabe si el sistema sigue
///   reservando; aplicar márgenes podría duplicar).
/// * `Failed` → `Some([0.0; 4])`: sin edge-to-edge fiable no se añaden
///   márgenes de motor (el sistema ya gestiona las barras).
/// * `Ready` + [`AndroidWindowPolicy::SafeArea`] → los insets lógicos
///   (barras + cutout; el IME va por su canal).
/// * `Ready` + [`AndroidWindowPolicy::EdgeToEdge`] → ceros (contenido detrás
///   de las barras, sin márgenes automáticos).
#[cfg(any(target_os = "android", test))]
#[must_use]
fn android_root_insets_for(
    policy: AndroidWindowPolicy,
    setup: AndroidSetupState,
    logical_safe_area: [f32; 4],
) -> Option<[f32; 4]> {
    match setup {
        AndroidSetupState::Pending => None,
        AndroidSetupState::Failed => Some([0.0; 4]),
        AndroidSetupState::Ready => match policy {
            AndroidWindowPolicy::SafeArea => Some(logical_safe_area),
            AndroidWindowPolicy::EdgeToEdge => Some([0.0; 4]),
        },
    }
}

/// Decisión de recuperación ante un error de frame o un device perdido.
///
/// # Política final (ÚNICA para desktop y Android)
///
/// El renderer expone `device_lost()`, que responde si `wgpu` perdió el
/// device o reportó un error no capturado. Un device perdido invalida TODO
/// (buffers, pipelines, swapchain), así que solo se cura recreándolo; una
/// superficie perdida (`SurfaceError::Lost`) es el caso clásico de hotplug de
/// monitor / cambio de GPU / NativeWindow muerto en Android; y
/// `SurfaceError::Validation` es un error de la APLICACIÓN (uso inválido de
/// `wgpu`), no del entorno: re-crear el renderer NO lo arregla — antes se
/// malgastaban las 8 re-creaciones del presupuesto ocultando el bug real, por
/// eso ahora es fatal de inmediato.
///
/// | Entrada                                   | Decisión                    |
/// |-------------------------------------------|-----------------------------|
/// | `device_lost == true`                     | `Recover(DeviceLost)`       |
/// | `SurfaceLost` (y presupuesto > 0)         | `Recover(SurfaceLost)`      |
/// | `SurfaceValidation`                       | `Fatal` (error de la app)   |
/// | `Timeout` / `Occluded` / `Outdated`       | `Skip` (los gestiona el caller: primer-show/retry) |
/// | Cualquier otro error                      | `Fatal`                     |
///
/// El presupuesto ([`SURFACE_RECOVERY_BUDGET`]) se comparte: un device perdido
/// que no se recupera con N re-creaciones también pasa a `Fatal`, para no
/// girar en un loop redraw→recreate indefinido. `Timeout`/`Occluded`/
/// `Outdated` NUNCA llegan aquí como error fatal: `render_frame` los trata
/// como frame saltado y reintenta (política de primer show y de ventana
/// oculta), por eso esta función no los clasifica.
///
/// * `Recover(cause)`: el caller suelta el renderer, lo re-crea con
///   [`App::recreate_renderer`], decrementa el presupuesto y re-marca
///   `dirty`: el próximo redraw repinta TODO sobre el renderer nuevo.
/// * `Fatal`: propagar el error original a `App::fatal` y salir del loop.
///
/// Función PURA (sin estado, sin plataforma): testeable sin ventana.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryDecision {
    /// Intentar recuperación: drop renderer + re-create (presupuesto > 0).
    Recover(RecoveryCause),
    /// Error fatal: propagar a `App::fatal` y salir del event loop.
    Fatal,
}

/// Causa de una decisión [`RecoveryDecision::Recover`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryCause {
    /// Swapchain roto (`SurfaceError::Lost`): hotplug, cambio de GPU, etc.
    SurfaceLost,
    /// Device lógico perdido (`Renderer::device_lost`): recreación completa.
    DeviceLost,
}

/// Clasifica un error de frame con el presupuesto restante y la señal
/// `device_lost` del renderer (fn pura — ver [`RecoveryDecision`] para la
/// política completa y su tabla).
///
/// `device_lost` tiene PRIORIDAD sobre `err`: si el device ya está perdido,
/// da igual qué error de superficie se haya observado — la recuperación es la
/// misma (recreación completa) y se reporta como [`RecoveryCause::DeviceLost`].
/// `err` es `Option` porque el chequeo previo al frame no tiene un error de
/// `wgpu` que pasar (solo la señal del getter): en ese caso se usa
/// `device_lost == true` con `None`.
fn surface_recovery_decision(
    err: Option<&EngineError>,
    budget: u32,
    device_lost: bool,
) -> RecoveryDecision {
    if budget == 0 {
        return RecoveryDecision::Fatal;
    }
    if device_lost {
        return RecoveryDecision::Recover(RecoveryCause::DeviceLost);
    }
    match err {
        Some(EngineError::DeviceLost) => RecoveryDecision::Recover(RecoveryCause::DeviceLost),
        Some(EngineError::SurfaceLost) => RecoveryDecision::Recover(RecoveryCause::SurfaceLost),
        // `SurfaceValidation` es un error de la APP: re-crear no lo cura.
        // Los demás errores tampoco son de superficie recuperable.
        _ => RecoveryDecision::Fatal,
    }
}

/// Presupuesto de re-creaciones del renderer ante errores recuperables
/// ([`surface_recovery_decision`]): `SurfaceLost` y `DeviceLost` comparten
/// este presupuesto. Se decrementa con cada intento, se RESTAURA con cada
/// present exitoso ([`App::restore_surface_budget`], llamado desde
/// `render_frame`) y agotado la decisión pasa a `Fatal` — evita un loop
/// infinito redraw→recreate cuando el sistema no vuelve a entregar superficie
/// (p. ej. la app en background sin NativeWindow, una GPU realmente ausente en
/// desktop, o un device perdido que no se recupera).
const SURFACE_RECOVERY_BUDGET: u32 = 8;

/// Calcula la [`FrameInfo`] de un frame SIN ventana: fn pura y testeable —
/// la matemática de `dt`/`elapsed` no depende del backend ni del loop.
///
/// * `last`: `Instant` del frame anterior (`None` = primer frame → `dt`
///   0.0, como pide el contrato de F11).
/// * `start`: `Instant` de arranque del motor (`App::frame_start`): origen
///   de `elapsed`.
/// * `now`: `Instant` actual. `Instant` es monotónico, así que `now >=
///   last` y `now >= start` SIEMPRE: el clamp a `>= 0.0` es defensivo y
///   documental — un `dt` negativo no puede ocurrir.
/// * `count`: frames ya emitidos; se reporta SIN incrementar (el
///   incremento es responsabilidad del caller, `App::run_frame_handler`).
/// * `viewport`: tamaño LÓGICO de la superficie como `[ancho, alto]`
///   (F14a) — la MISMA viewport que consume el layout del árbol
///   (`Renderer::logical_size`), en px lógicos. La baja el caller porque
///   esta fn es pura y no toca el renderer.
/// * `safe_area`: insets de safe area LÓGICOS del frame
///   `[left, top, right, bottom]` (F14b), en px lógicos (ceros en desktop;
///   en Android se actualizan en los eventos de ventana). La baja el caller
///   desde [`SafeAreaStore::logical`].
/// * `keyboard_inset`: alto del teclado virtual (IME) en px LÓGICOS, canal
///   INDEPENDIENTE de la safe area (0 en desktop y API < 30). La baja el
///   caller desde [`SafeAreaStore::keyboard_inset`].
fn frame_info(
    last: Option<Instant>,
    start: Instant,
    now: Instant,
    count: u64,
    viewport: [f32; 2],
    safe_area: [f32; 4],
    keyboard_inset: f32,
) -> FrameInfo {
    let dt = last.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
    FrameInfo {
        // `Instant` es monotónico: `dt` jamás es negativo; el clamp documenta
        // el contrato y blinda ante un reloj defectuoso de plataforma rara.
        dt: dt.max(0.0),
        elapsed: now.saturating_duration_since(start).as_secs_f32(),
        frame: count,
        viewport,
        safe_area,
        keyboard_inset,
    }
}

/// ¿Debe el motor pedir el teclado virtual (IME) en este frame?
///
/// Función PURA y testeable (sin ventana ni plataforma): la política del
/// motor es "el IME se muestra sólo si el widget que lo pidió
/// ([`WidgetTree::ime_active`]) es EXACTAMENTE el widget con foco
/// ([`WidgetTree::focused`])". Racional:
///
/// * `ime_active = None` → nadie pide teclado: `false`.
/// * `ime_active = Some(a)` y `focused = Some(a)` (el campo de texto que pide
///   el IME tiene el foco) → `true`.
/// * `ime_active = Some(a)` pero el foco está en otro widget (o en ninguno:
///   la app cerró el teclado con `set_focus(None)`) → `false`: el teclado se
///   oculta aunque el flag siga puesto. Es el caso típico de un `blur`
///   tardío: el motor no depende del orden en que el control actualice los
///   dos flags.
///
/// El motor compara este resultado con el último estado aplicado
/// (`App::ime_allowed_state`) y sólo llama a `Window::set_ime_allowed` en
/// TRANSICIONES, no en cada frame; ver [`ime_sync_plan`] para la
/// re-petición por toque.
///
/// [`WidgetTree::ime_active`]: crate::tree::WidgetTree::ime_active
/// [`WidgetTree::focused`]: crate::tree::WidgetTree::focused
#[must_use]
fn should_allow_ime(ime_active: Option<WidgetId>, focused: Option<WidgetId>) -> bool {
    match ime_active {
        Some(wanted) => focused == Some(wanted),
        None => false,
    }
}

/// Decisión pura (sin ventana) de [`App::sync_ime_state`]: si hay que llamar
/// a `Window::set_ime_allowed` y qué serial de re-petición queda consumido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeSyncPlan {
    /// `true` si toca aplicar `allow` a winit en este frame.
    apply: bool,
    /// Serial observado que el motor debe recordar como consumido.
    seen: u64,
}

/// Área lógica del caret que winit usa para ubicar la ventana de candidatos.
#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, PartialEq)]
struct ImeCursorArea {
    position: [f64; 2],
    size: [f64; 2],
}

#[cfg(not(target_os = "android"))]
impl ImeCursorArea {
    fn from_rect(rect: [f32; 4]) -> Option<Self> {
        if !rect.iter().all(|value| value.is_finite()) || rect[2] <= 0.0 || rect[3] <= 0.0 {
            return None;
        }
        Some(Self {
            position: [f64::from(rect[0]), f64::from(rect[1])],
            size: [f64::from(rect[2]), f64::from(rect[3])],
        })
    }
}

/// Actualiza el cache y devuelve un área solo si cambió. `None` también
/// limpia el cache (p. ej. al perder foco en un editor).
#[cfg(not(target_os = "android"))]
fn take_changed_ime_cursor_area(
    previous: &mut Option<ImeCursorArea>,
    next: Option<ImeCursorArea>,
) -> Option<ImeCursorArea> {
    if *previous == next {
        return None;
    }
    *previous = next;
    next
}

/// Planifica la sincronización del IME para un frame.
///
/// # Regla
///
/// `apply = (allow != applied || (allow && request != seen)) && (!allow || window_focused)`
///
/// * **Transición** (`allow != applied`): se aplica (abrir o cerrar), como en
///   la v1, pero abrir exige foco REAL de ventana.
/// * **Re-petición** (`allow && request != seen`): el editor ya enfocado
///   recibió un toque ([`WidgetTree::request_ime`]); aunque el estado
///   aplicado ya sea `true`, se vuelve a pedir `true` UNA vez con foco de
///   ventana. Es *best effort*: en Android el sistema pudo ocultar el teclado
///   sin cambiar `ime_allowed_state` (winit/android-activity usan
///   `SHOW_IMPLICIT`).
/// * **Frames quietos**: `allow == applied` y sin serial nuevo → no se toca
///   winit (cero llamadas repetidas por frame).
/// * **Consumo con `allow == false`**: nunca se aplica la re-petición, pero
///   se devuelve el serial en `seen` para descartarlo; así no queda una
///   petición pendiente que reabra el teclado más tarde sin un toque nuevo.
/// * **Foco de ventana** (`window_focused`): abrir (`allow == true`) requiere
///   que la ventana tenga el foco. Cerrar (`allow == false`) se aplica
///   siempre. Esto es lo que evita que un `Focused(false)` con
///   `applied == false` y `allow == true` reabra el teclado en el frame
///   siguiente: consumir el serial NO basta, porque `allow != applied` sigue
///   siendo cierto. El foco real se obtiene de `Window::has_focus` (misma
///   fuente que `WindowEvent::Focused`; en Android, el `HAS_FOCUS` de winit
///   actualizado en `GainedFocus`/`LostFocus`).
///
/// No se reacciona a `Ime::Disabled` reabriendo: el evento consume el serial
/// pendiente y no toca `applied`; sólo un serial nuevo reabre. Ese contrato
/// cubre las plataformas que entregan el evento; Android (winit 0.30.13) no lo
/// emite, así que allí el cierre por "atrás" lo observan las lecturas de insets
/// (`publish_keyboard_reading`) y reabrir exige igualmente un toque nuevo.
///
/// [`WidgetTree::request_ime`]: crate::tree::WidgetTree::request_ime
#[must_use]
fn ime_sync_plan(
    allow: bool,
    applied: bool,
    request: u64,
    seen: u64,
    window_focused: bool,
) -> ImeSyncPlan {
    ImeSyncPlan {
        apply: (allow != applied || (allow && request != seen)) && (!allow || window_focused),
        seen: request,
    }
}

/// Identidad mínima de la sesión de edición que originó un reset IME.
///
/// Un reset pendiente (ventana sin foco o IME no permitido) solo puede
/// aplicarse si al recuperar la oportunidad sigue apuntando a la MISMA sesión:
/// mismo editor enfocado, mismo token de sesión de texto y mismo serial de
/// petición IME. Si cualquiera cambió (editor destruido, foco movido a otro
/// editor, sesión refrescada o toque nuevo), el reset es obsoleto.
#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeResetOrigin {
    /// Widget enfocado al observar el reset (editor de destino).
    focused: Option<WidgetId>,
    /// Token de la sesión de texto activa en ese momento.
    session: Option<crate::text_input::SessionId>,
    /// Serial de petición IME observado (toque/sesión).
    request: u64,
}

/// Qué hacer en este frame con un reset IME pendiente.
#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImeResetAction {
    /// Aún no se puede aplicar (sin foco de ventana o sin IME aplicado): se
    /// conserva para un frame posterior.
    Hold,
    /// Misma sesión y condiciones dadas: resetear la composición del SO.
    Apply,
    /// La sesión de origen ya no es válida: descartar y desarmar el `Commit`.
    Discard,
}

/// Decide qué hacer con un reset IME pendiente (función PURA, sin ventana).
///
/// * Identidad distinta (`origin != current`) → [`ImeResetAction::Discard`]:
///   el reset pertenece a una sesión que ya no existe; no debe afectar a la
///   nueva (y hay que desarmar `ime_stale_commit`).
/// * Misma identidad pero sin IME aplicado o sin foco de ventana →
///   [`ImeResetAction::Hold`]: se conserva sin consumir semánticamente.
/// * Misma identidad, IME aplicado y ventana enfocada → [`ImeResetAction::Apply`].
#[cfg(not(target_os = "android"))]
#[must_use]
fn ime_reset_action(
    origin: ImeResetOrigin,
    current: ImeResetOrigin,
    ime_applied: bool,
    window_focused: bool,
) -> ImeResetAction {
    if origin != current {
        ImeResetAction::Discard
    } else if ime_applied && window_focused {
        ImeResetAction::Apply
    } else {
        ImeResetAction::Hold
    }
}

/// Acción de integración que el frame debe aplicar al puente JNI del IME
/// Android (solo cuando el puente está instalado; ver
/// [`AndroidImeBridge`](crate::android_ime)).
///
/// Es la traducción PURA del [`ImeSyncPlan`] al contrato del puente:
///
/// * [`ImeBridgeAction::None`]: frame quieto (sin transición ni re-petición).
///   El motor no toca la visibilidad ni refresca la sesión.
/// * [`ImeBridgeAction::SetVisible`] con `visible = false`: ocultar. Nunca
///   refresca: el puente conserva la sesión Java para reabrirla en un toque
///   posterior, igual que `Window::set_ime_allowed(false)` en el camino
///   legacy.
/// * [`ImeBridgeAction::SetVisible`] con `visible = true`: mostrar. `refresh`
///   reabre la sesión del árbol (`End` + `Begin` nuevo) cuando hace falta:
///   - no hay sesión abierta (tras `Focused(false)`/`Suspended`, o un
///     `fail-closed` del puente) y el editor sigue enfocado; o
///   - hubo una RE-PETICIÓN (`request != seen`): el sistema pudo ocultar el
///     teclado sin avisar (botón "atrás" en Android) y el puente no puede
///     deducirlo de `java_visible`; el `Begin` nuevo vuelve a sembrar Java y
///     su `show` reabre el teclado UNA vez. Es el único camino portable con el
///     puente actual: Java trata `endTextInput` como ocultar best-effort y el
///     `Begin`+`show` siguiente vuelve a mostrarlo (puede verse como un
///     hide/show breve en el toque; no hay doble show del mismo intent).
///
///   Con una sesión viva y sin re-petición solo se pide la visibilidad: el
///   puente deduplica `showTextInput` por transición.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImeBridgeAction {
    /// Nada que aplicar en este frame.
    None,
    /// Fijar visibilidad; `refresh` reabre la sesión antes de mostrarla.
    SetVisible {
        /// Visibilidad pedida al puente.
        visible: bool,
        /// ¿Refrescar la sesión del árbol (`End` + `Begin` nuevos)?
        refresh: bool,
    },
}

/// Traduce el plan del frame a la acción del puente JNI (ver
/// [`ImeBridgeAction`]). `request_is_new` es el término de re-petición del
/// plan (`allow && request != seen`) y `session_open` indica si el árbol
/// conserva una sesión de entrada de texto viva.
#[cfg(any(target_os = "android", test))]
#[must_use]
fn ime_bridge_action(
    plan: ImeSyncPlan,
    allow: bool,
    request_is_new: bool,
    session_open: bool,
) -> ImeBridgeAction {
    if !plan.apply {
        return ImeBridgeAction::None;
    }
    if !allow {
        return ImeBridgeAction::SetVisible {
            visible: false,
            refresh: false,
        };
    }
    ImeBridgeAction::SetVisible {
        visible: true,
        refresh: request_is_new || !session_open,
    }
}

/// Retardo de la PRIMERA muestra de una obligación de petición del IME.
///
/// Se usa al armar la obligación tras una llamada real a
/// `Window::set_ime_allowed(true|false)`: el orden de winit es asíncrono
/// (`SHOW_IMPLICIT`) y el inset puede publicarse varios frames después, sin
/// evento nativo. Las muestras siguientes (reintentos acotados) usan
/// `IME_WATCHDOG_INTERVAL`, hasta agotar `IME_PROBE_SAMPLES`. No hay `Poll`.
#[cfg(any(target_os = "android", test))]
const IME_PROBE_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// Muestras máximas de una obligación de petición del IME (apertura o cierre).
///
/// Ventana ACOTADA: primera muestra a `IME_PROBE_DELAY` (200 ms) y las
/// siguientes cada `IME_WATCHDOG_INTERVAL` (250 ms). Con 4 muestras la
/// obligación caduca en ~950 ms aunque el canal nunca publique: no hay
/// reintentos infinitos ni un watchdog derivado de un canal inválido.
#[cfg(any(target_os = "android", test))]
const IME_PROBE_SAMPLES: u8 = 4;

/// Intervalo del watchdog del IME Android con el teclado VISIBLE.
///
/// Con el teclado ya publicado (`keyboard_inset > 0`) no hay ningún evento que
/// avise del cierre por "atrás" (winit 0.30.13 en Android descarta los eventos
/// de insets y no emite `WindowEvent::Ime`). El watchdog se rearma cada 250 ms
/// SOLO mientras el teclado está visible con foco y renderer vivo; al observar
/// `keyboard_inset = 0` se detiene (sin `Poll` ni intervalo perpetuo).
#[cfg(any(target_os = "android", test))]
const IME_WATCHDOG_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// Fase de una obligación de sondeo del IME Android.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImeProbeKind {
    /// Confirmar que `set_ime_allowed(true)` llega a publicar el teclado.
    Opening,
    /// Confirmar que `set_ime_allowed(false)` retira el teclado.
    Closing,
}

/// Resultado del canal IME de una lectura de insets.
///
/// Distingue "no se pudo leer nada" de "lectura válida sin canal IME" y de un
/// valor real: `Unavailable`/`Unknown` NO son un cero y nunca deben cerrar el
/// teclado por sí solos.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImeChannel {
    /// La lectura completa falló (JNI/reader ausente): el store no se tocó.
    Unavailable,
    /// La safe area se leyó pero el canal IME no: el store conserva el valor
    /// previo del teclado.
    Unknown,
    /// Altura IME real en px FÍSICOS (0 = teclado cerrado leído de verdad).
    Known(u32),
}

#[cfg(any(target_os = "android", test))]
impl ImeChannel {
    /// Altura física real, sólo si la lectura del canal fue válida.
    #[must_use]
    fn known_px(self) -> Option<u32> {
        match self {
            Self::Known(px) => Some(px),
            Self::Unavailable | Self::Unknown => None,
        }
    }
}

/// Clasifica el canal IME de una lectura SIN interpretar `None` como cero.
#[cfg(any(target_os = "android", test))]
#[must_use]
fn ime_channel(ime_bottom: Option<u32>) -> ImeChannel {
    match ime_bottom {
        Some(px) => ImeChannel::Known(px),
        None => ImeChannel::Unknown,
    }
}

/// Resultado interno de un poll de insets para el scheduler del IME.
///
/// Solo lo construyen los helpers de lectura Android (`ingest_safe_area_insets`
/// y `poll_ime_insets`); los tests ejercitan la política con `ImeChannel`.
#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, PartialEq)]
struct ImePollOutcome {
    /// Cambió algún canal del store en esta lectura.
    changed: bool,
    /// Validez/valor del canal IME.
    ime: ImeChannel,
}

/// Entorno en el que un sondeo puede seguir vivo.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeProbeEnv {
    /// Último `set_ime_allowed` aplicado (`ime_allowed_state`).
    allow: bool,
    window_focused: bool,
    renderer_alive: bool,
}

/// Fases VENCIDAS de un tick, tomadas de forma independiente.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeProbeDue {
    request: bool,
    watchdog: bool,
}

/// Qué espera el loop tras decidir los deadlines del IME.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImeLoopWake {
    /// Sin deadlines: `ControlFlow::Wait` (nunca un `WaitUntil` vencido).
    Wait,
    /// Despertar en el deadline más temprano de cualquier fase.
    WaitUntil(Instant),
}

/// Lo que decide una vuelta del loop ([`App::run_turn`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoopTurn {
    /// Hasta cuándo dormir; `None` es [`ControlFlow::Wait`].
    deadline: Option<Instant>,
    /// Toca pedir un frame. Ya se descontó de [`App::dirty`].
    redraw: bool,
}

/// Deadline más temprano de cuatro timers independientes (IME Android, long
/// press táctil, fling táctil y autoscroll de editores): el loop despierta en
/// el mínimo y cada poll consume solo lo que venció. Sin ninguno devuelve
/// `None` → `ControlFlow::Wait`. Función pura para testear el scheduling sin
/// ventana ni event loop.
fn earliest_deadline(
    a: Option<Instant>,
    b: Option<Instant>,
    c: Option<Instant>,
    d: Option<Instant>,
) -> Option<Instant> {
    [a, b, c, d].into_iter().flatten().min()
}

/// Obligación de sondeo tras una llamada real a `set_ime_allowed`.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeRequestProbe {
    deadline: Instant,
    kind: ImeProbeKind,
    /// Muestras restantes, incluida la programada en `deadline`.
    samples_left: u8,
}

/// Scheduler del IME Android: dos fases INDEPENDIENTES.
///
/// * `request`: obligación de confirmar la última petición real (`Opening` o
///   `Closing`), con presupuesto acotado de `IME_PROBE_SAMPLES`.
/// * `watchdog`: vigilancia del teclado VISIBLE cada `IME_WATCHDOG_INTERVAL`.
///
/// `next_deadline` sólo se usa para PROGRAMAR el `WaitUntil` (el más
/// temprano); consumir una fase jamás destruye la otra. `Unavailable`/
/// `Unknown` no son un cero: no se convierten en "cerrado" ni rearman un
/// watchdog a partir de un canal inválido.
///
/// # Con avisos de insets (P075)
///
/// Leer cada 250 ms no basta: si una lectura cae en el cero transitorio de un
/// ocultar→mostrar, el watchdog se detiene y nadie ve el teclado que vuelve a
/// aparecer. Con `ImeNativeActivity` Android avisa de CADA cambio
/// ([`crate::android_insets_events`]) y el estado converge sin watchdog. Las dos
/// fases quedan para las Activities sin ese puente, y la de petición, además,
/// como respaldo acotado.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Default)]
struct ImeProbeState {
    request: Option<ImeRequestProbe>,
    watchdog: Option<Instant>,
    /// Android avisa de cada cambio de insets: el vigilante periódico sobra y
    /// no se arma. Las peticiones conservan su comprobación acotada.
    events: bool,
}

#[cfg(any(target_os = "android", test))]
impl ImeProbeState {
    /// Programa (o REEMPLAZA) la obligación de la última petición real.
    fn arm_request(&mut self, kind: ImeProbeKind, now: Instant) {
        self.request = Some(ImeRequestProbe {
            deadline: now + IME_PROBE_DELAY,
            kind,
            samples_left: IME_PROBE_SAMPLES,
        });
    }

    /// Con avisos de Android se retira el vigilante periódico.
    fn set_events(&mut self, events: bool) {
        self.events = events;
        if events {
            self.watchdog = None;
        }
    }

    /// Arma el watchdog sin adelantar un deadline ya pendiente. No-op si
    /// Android avisa de los cambios.
    fn arm_watchdog(&mut self, now: Instant) {
        if self.events {
            return;
        }
        let candidate = now + IME_WATCHDOG_INTERVAL;
        self.watchdog = Some(match self.watchdog {
            Some(pending) => pending.min(candidate),
            None => candidate,
        });
    }

    /// Arma el watchdog visible y conserva la obligación existente.
    ///
    /// Regla ESTRICTA: `ensure` NO crea una obligación de petición desde cero
    /// (ni reinicia `samples_left`): sólo `arm_request` —llamado tras una
    /// llamada REAL a `set_ime_allowed`— abre/cierra obligaciones. Aquí no se
    /// resucita el presupuesto tras un cierre confirmado, un agotamiento o un
    /// `recreate_renderer` que canceló la petición. Con el teclado visible,
    /// mantiene el watchdog; sin foco o sin renderer no crea timers.
    fn ensure(&mut self, env: ImeProbeEnv, keyboard_inset: f32, now: Instant) {
        if !env.window_focused || !env.renderer_alive {
            return;
        }
        if keyboard_inset > 0.0 {
            self.arm_watchdog(now);
        }
    }

    /// Deadline más temprano de cualquier fase. Sólo para PROGRAMAR.
    #[must_use]
    fn next_deadline(&self) -> Option<Instant> {
        match (
            self.request.as_ref().map(|probe| probe.deadline),
            self.watchdog,
        ) {
            (Some(request), Some(watchdog)) => Some(request.min(watchdog)),
            (Some(request), None) => Some(request),
            (None, Some(watchdog)) => Some(watchdog),
            (None, None) => None,
        }
    }

    /// Decisión de `ControlFlow`: sin deadline SIEMPRE `Wait`.
    #[must_use]
    fn loop_wake(&self) -> ImeLoopWake {
        match self.next_deadline() {
            Some(deadline) => ImeLoopWake::WaitUntil(deadline),
            None => ImeLoopWake::Wait,
        }
    }

    /// Fases vencidas en `now`, SIN consumirlas todavía.
    #[must_use]
    fn take_due(&self, now: Instant) -> ImeProbeDue {
        ImeProbeDue {
            request: self.request.is_some_and(|probe| now >= probe.deadline),
            watchdog: self.watchdog.is_some_and(|deadline| now >= deadline),
        }
    }

    /// Planifica la próxima muestra de una obligación o la extingue.
    fn reschedule_request(&mut self, probe: ImeRequestProbe, now: Instant) {
        if probe.samples_left > 0 {
            self.request = Some(ImeRequestProbe {
                deadline: now + IME_WATCHDOG_INTERVAL,
                ..probe
            });
        } else {
            self.request = None;
        }
    }

    /// Aplica una lectura a las fases vencidas, cada una por separado.
    fn observe(&mut self, due: ImeProbeDue, ime: ImeChannel, env: ImeProbeEnv, now: Instant) {
        if due.watchdog {
            // Consumir el watchdog ANTES de decidir: un canal inválido no lo
            // rearma (evita un bucle con JNI caída).
            self.watchdog = None;
            if env.window_focused && env.renderer_alive && ime.known_px().is_some_and(|px| px > 0) {
                self.arm_watchdog(now);
            }
        }
        if due.request {
            self.observe_request(ime, env, now);
        }
    }

    fn observe_request(&mut self, ime: ImeChannel, env: ImeProbeEnv, now: Instant) {
        let Some(mut probe) = self.request else {
            return; // sin obligación: la otra fase no programa por su cuenta
        };
        probe.samples_left = probe.samples_left.saturating_sub(1);

        if !env.window_focused || !env.renderer_alive {
            self.request = None;
            return;
        }

        match probe.kind {
            ImeProbeKind::Opening => {
                if !env.allow {
                    // El cierre manda: se cancela la apertura y se programa
                    // una comprobación de cierre (sin volver a abrir el IME).
                    self.request = None;
                    self.arm_request(ImeProbeKind::Closing, now);
                } else if ime.known_px().is_some_and(|px| px > 0) {
                    // Teclado publicado: la obligación de apertura termina y
                    // el watchdog visible toma el relevo.
                    self.request = None;
                    self.arm_watchdog(now);
                } else {
                    // Cero VÁLIDO, `Unknown` o `Unavailable`: no se confirma
                    // apertura; reintento ACOTADO por el presupuesto.
                    self.reschedule_request(probe, now);
                }
            }
            ImeProbeKind::Closing => {
                if env.allow {
                    // Se reabrió: la comprobación de cierre ya no aplica.
                    self.request = None;
                } else if ime.known_px().is_some_and(|px| px > 0) {
                    // Aún visible tras el hide: el watchdog (sólo visible)
                    // vigila hasta que el canal publique 0.
                    self.request = None;
                    self.arm_watchdog(now);
                } else if ime.known_px() == Some(0) {
                    // Cierre confirmado: no queda nada que sondear.
                    self.request = None;
                    self.watchdog = None;
                } else {
                    // Canal inválido: reintento acotado, sin watchdog.
                    self.reschedule_request(probe, now);
                }
            }
        }
    }

    /// Fase de petición vigente (diagnóstico y tests de estado).
    #[must_use]
    fn request_kind(&self) -> Option<ImeProbeKind> {
        self.request.map(|probe| probe.kind)
    }

    /// Deadline del watchdog vigente (diagnóstico).
    #[must_use]
    fn watchdog_deadline(&self) -> Option<Instant> {
        self.watchdog
    }

    /// Cancela TODAS las fases (sin foco, suspensión, renderer fuera).
    fn cancel_all(&mut self) {
        self.request = None;
        self.watchdog = None;
    }
}

/// ¿Toca ejecutar la fase post-layout en este frame? (B0-M03)
///
/// Política v1: **solo si el layout corrió de verdad en este frame**
/// (`layout_ran` = `needs_layout` era `true` Y el árbol tenía raíz, así que
/// [`WidgetTree::compute_layout`](crate::tree::WidgetTree::compute_layout) se
/// ejecutó). Racional:
///
/// * El propósito del hook es que la app consulte geometría FRESCA. En un
///   frame que solo re-empaqueta escena (paint/scroll) no hay geometría
///   nueva: invocarlo daría la misma información del frame anterior y
///   añadiría trabajo en cada scroll/repaint sin beneficio.
/// * Es la opción SIMPLE y acotada: no hay que rastrear "overlays
///   pendientes". Si FASE B necesita despertar el hook en frames sin layout
///   (p. ej. un overlay marcado dirty por una señal), la extensión vive en
///   ESTA función — punto único de la política — sin tocar `render_frame`.
///
/// Función PURA (sin estado, sin ventana): la decisión es testeable sin
/// event loop. La INVOCACIÓN real del handler necesita ventana/renderer y se
/// verifica en QA con el camino real del motor.
#[must_use]
fn should_run_post_layout(layout_ran: bool) -> bool {
    layout_ran
}

/// Despacha los hooks POST-LAYOUT por widget del árbol SÓLO si la fase
/// post-layout corre (`layout_ran`), reutilizando la MISMA política que el
/// handler app-level ([`should_run_post_layout`]).
///
/// Devuelve cuántos hooks se invocaron (0 si no había layout fresco o ningún
/// widget registró hook). Función pura respecto a ventana/renderer: se testea
/// sin event loop y `render_frame` la usa como punto único.
fn run_tree_post_layout_hooks(tree: &mut WidgetTree, layout_ran: bool) -> usize {
    if should_run_post_layout(layout_ran) {
        tree.run_post_layout_hooks()
    } else {
        0
    }
}

/// Presupuesto de frames de ASENTAMIENTO para la fase post-layout.
///
/// Si tras ejecutar los hooks el árbol sigue con `needs_layout` (p. ej. un
/// hook creó el pool de selección o cambió geometría absoluta), el motor pide
/// UN redraw adicional para que ese layout se compute y la fase post-layout
/// vuelva a correr. El presupuesto impide encadenar redraws infinitos si un
/// hook ensucia layout en cada pasada. Se RENUEVA con cada mutación/evento
/// externo (`App::mark_dirty`), no dentro del encadenado interno.
const POST_LAYOUT_SETTLE_BUDGET: u32 = 1;

/// Escribe los dos campos de "frame pendiente" sin tomar `&mut App`.
///
/// Necesario en `window_event` mientras hay un préstamo de `self.window` vivo:
/// el compilador permite préstamos DISJUNTOS de campos, pero no una llamada a
/// `&mut self`. `App::mark_dirty` y los eventos de ventana comparten esta
/// lógica exacta (sin duplicar la semántica del presupuesto).
fn mark_external_dirty(dirty: &mut bool, budget: &mut u32) {
    *dirty = true;
    *budget = POST_LAYOUT_SETTLE_BUDGET;
}

/// ¿El drenado de `Change` debe reprogramar otro ciclo?
///
/// `pending > 0`: quedaron avisos diferidos y el motor debe volver a entrar
/// (wake/dirty puntual) para drenarlos. `tree_changed`: el lote mutó
/// layout/escena por debajo del frame en curso (p. ej. un listener cambió
/// geometría) aunque la cola haya quedado vacía; sin otro frame el
/// `build_scene` del frame actual re-emitiría geometría pre-drenado. Con la
/// cola vacía y el árbol limpio NO se genera ningún update. Función pura para
/// testear la decisión sin event loop.
#[must_use]
fn change_drain_requests_next_cycle(pending: usize, tree_changed: bool) -> bool {
    pending > 0 || tree_changed
}

/// Política pura del asentamiento post-layout: consume una unidad del
/// presupuesto y devuelve `true` si hay que pedir el redraw de asentado.
#[must_use]
fn take_post_layout_settle(budget: &mut u32, needs_layout_after: bool) -> bool {
    if needs_layout_after && *budget > 0 {
        *budget -= 1;
        true
    } else {
        false
    }
}

/// Eventos de ciclo de vida Android que afectan al gate del clipboard.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardForegroundEvent {
    /// La ventana REAL ganó el foco (`WindowEvent::Focused(true)`).
    FocusGained,
    /// La ventana perdió el foco (`WindowEvent::Focused(false)`).
    FocusLost,
    /// La Activity se reanudó. NO implica foco real de ventana.
    Resumed,
    /// La Activity pasa a background (`ApplicationHandler::suspended`).
    Suspended,
}

/// Foreground que la integración debe publicar en el backend del clipboard.
///
/// * `FocusGained` → `Some(true)`: sólo el foco REAL de ventana abre el gate.
/// * `FocusLost`/`Suspended` → `Some(false)`: fail closed.
/// * `Resumed` → `None`: no se toca el gate. Android puede reanudar la
///   Activity sin que la ventana esté enfocada y el foco real llega (si
///   llega) como `Focused(true)`; el ciclo de vida por sí solo no prueba
///   primer plano.
///
/// Función PURA (sin ventana ni backend): testeable en host.
#[cfg(any(target_os = "android", test))]
#[must_use]
fn clipboard_foreground_for(event: ClipboardForegroundEvent) -> Option<bool> {
    match event {
        ClipboardForegroundEvent::FocusGained => Some(true),
        ClipboardForegroundEvent::FocusLost | ClipboardForegroundEvent::Suspended => Some(false),
        ClipboardForegroundEvent::Resumed => None,
    }
}

/// Override de pruebas de `prefers-reduced-motion`.
///
/// `UI_REDUCED_MOTION=1` (o `true`) lo activa y `=0` (o `false`) lo desactiva.
/// `None` = sin override: cada plataforma decidirá (tanda 2).
fn reduced_motion_env_override() -> Option<bool> {
    match std::env::var("UI_REDUCED_MOTION").ok()?.as_str() {
        "1" | "true" | "TRUE" => Some(true),
        "0" | "false" | "FALSE" => Some(false),
        _ => None,
    }
}

/// Resuelve la preferencia efectiva: el override por entorno SIEMPRE gana
/// sobre la preferencia de plataforma.
fn resolve_reduced_motion(env_override: Option<bool>, platform: Option<bool>) -> Option<bool> {
    env_override.or(platform)
}

/// Evento de usuario interno del engine.
///
/// # Por qué no deriva `Clone`/`Copy`/`PartialEq`
///
/// El motor despierta el event loop desde el núcleo reactivo con
/// [`EngineEvent::StateDrain`]. En macOS se añade [`EngineEvent::A11y`], que
/// transporta un [`accesskit_winit::Event`]; ese tipo solo implementa `Debug`
/// (no `Clone` ni `PartialEq`), así que el enum completo se queda con `Debug`.
/// El único sitio que comparaba el evento (`user_event`) usa `match`, que no
/// necesita `PartialEq`.
#[derive(Debug)]
pub enum EngineEvent {
    /// Hay notificaciones reactivas pendientes: drenar en el hilo UI.
    StateDrain,
    /// Petición del adaptador de accesibilidad de macOS (AccessKit).
    ///
    /// Lo entrega el `EventLoopProxy<EngineEvent>` que [`crate::a11y_macos`]
    /// pasa a `Adapter::with_event_loop_proxy`; se atiende en
    /// [`App::user_event`] (hilo UI). Solo existe en macOS: en el resto de
    /// targets no hay adaptador y la variante no se compila.
    #[cfg(any(windows, target_os = "macos"))]
    A11y(accesskit_winit::Event),
    /// Acción TalkBack reenviada por el adaptador; se despacha en el hilo UI.
    #[cfg(all(target_os = "android", feature = "a11y-android"))]
    AndroidA11yAction(accesskit::ActionRequest),
    /// El callback JNI del setup edge-to-edge Android terminó (éxito o
    /// fallo). Despierta el loop para que el siguiente frame aplique los
    /// insets de contenido de la raíz sin esperar a un evento del sistema.
    #[cfg(target_os = "android")]
    AndroidWindowSetupDone,
    /// El puente JNI del IME Android encoló comandos o dejó trabajo pendiente
    /// (`AndroidImeBridge::install` recibió este wake). Solo despierta el
    /// loop: el hilo UI drena la mailbox en el siguiente frame
    /// ([`App::poll_android_ime`]); el evento no transporta payload ni toca
    /// el árbol.
    #[cfg(target_os = "android")]
    AndroidImeWake,
    /// El puente de intents Android encoló eventos (TAREA 012-B). Solo
    /// despierta el loop: `user_event` entrega en el hilo UI, como máximo
    /// `MAX_EVENTS_PER_DRAIN` por vuelta. Sin payload.
    #[cfg(target_os = "android")]
    AndroidIntentWake,
    /// BACK confirmado por `OnBackInvokedCallback` (Android 13+). Uno por
    /// interacción.
    #[cfg(target_os = "android")]
    AndroidPlatformBack,
    /// Android despachó insets nuevos (barras, recorte o teclado). No lleva
    /// valores: el hilo UI relee el estado vigente. Interno del motor.
    #[cfg(target_os = "android")]
    AndroidInsetsChanged,
    /// Un presenter de menú nativo de selección (Android, y en el futuro
    /// macOS) encoló un evento o dejó trabajo pendiente. Solo despierta el
    /// loop: el hilo UI llama a `poll_platform_selection_menu` al inicio del
    /// frame siguiente. Interno del motor; no forma parte del contrato
    /// público estable.
    #[doc(hidden)]
    SelectionMenuWake,
}

/// ¿Un wake del menú macOS debe pedir frame inmediato?
///
/// `handle_selection_menu_wake` devuelve `true` cuando solo AGENDÓ
/// `openPending:` para una vuelta posterior del main run loop: no hay nada que
/// drenar todavía y forzar un frame sería trabajo inútil. Devuelve `false` en
/// un wake final/redundante (acción/dismiss/show-failed ya encolado o sin
/// petición): ahí sí hace falta `dirty` para que `render_frame` ejecute el
/// pump W1.
#[cfg(target_os = "macos")]
fn selection_menu_wake_marks_dirty(scheduled_open: bool) -> bool {
    !scheduled_open
}

/// Estado de la aplicación entre eventos.
struct App {
    config: EngineConfig,
    /// Árbol de UI retained (Fase 2): única fuente de verdad de la interfaz.
    ///
    /// Lo construye el builder de [`EngineConfig::build_ui`] una sola vez; el
    /// layout se (re)computa perezosamente en `render_frame` cuando la
    /// revisión del árbol o la viewport lo exigen.
    tree: WidgetTree,
    /// Estado de input (Fase 4): hover/press/focus/cursor y la traducción de
    /// los `WindowEvent` crudos a handlers y scroll sobre [`App::tree`].
    input: InputState,
    /// Escena intermedia de staging (rects listos para el renderer). Se
    /// reutiliza entre frames para no re-alocar y para que su revisión —que
    /// sube con cada `clear`/`push`— sea monotónica: es la clave de la cache
    /// de subida a la GPU del renderer.
    scene: Scene,
    /// Safe area (F14b): insets del sistema en px físicos `[left, top,
    /// right, bottom]`. Solo Android los escribe (vía JNI en los eventos de
    /// ventana de `run_android`); desktop nunca toca el store, así que se
    /// queda en ceros y `logical()` devuelve `[0.0; 4]` sin cambio de
    /// comportamiento.
    safe_area: SafeAreaStore,
    /// Último estado aplicado a `Window::set_ime_allowed` (qué cree el motor
    /// que pidió a la plataforma). Se compara con [`should_allow_ime`] en
    /// cada frame para llamar a winit sólo en TRANSICIONES: pedir el mismo
    /// estado en cada frame haría trabajo inútil (en Android puede
    /// re-abrir/re-cerrar el teclado).
    ime_allowed_state: bool,
    /// macOS can deliver a dead-key commit while dropping the matching
    /// Backspace press (but still delivering its release). Used only to
    /// restore that narrowly-scoped editing command.
    ime_commit_before_key: bool,
    /// Último [`WidgetTree::ime_request_serial`] consumido. Una re-petición
    /// (toque en el editor ya enfocado) avanza el serial del árbol y obliga
    /// a UNA llamada extra a `set_ime_allowed(true)` aunque
    /// `ime_allowed_state` ya sea `true`. Se consume SIEMPRE (también cuando
    /// el estado deseado es `false`) para que una petición vieja no reabra
    /// el teclado en un frame futuro; además `Ime::Disabled` y
    /// `Focused(false)` lo consumen al gestionar la pérdida de foco, sin tocar
    /// `ime_allowed_state` en el primer caso ni en la pérdida transitoria con
    /// puente Android.
    ime_request_seen: u64,
    /// Último rect lógico enviado a winit para anclar candidatos IME. En
    /// Android no se compila porque `set_ime_cursor_area` es un no-op.
    #[cfg(not(target_os = "android"))]
    ime_cursor_area: Option<ImeCursorArea>,
    /// Reset de composición IME observado pero todavía no aplicable (ventana
    /// sin foco o IME no permitido). Se conserva con la identidad de la sesión
    /// que lo originó y se aplica al recuperar el foco SOLO si sigue siendo la
    /// misma; si no, se descarta y desarma el primer `Commit` directo.
    #[cfg(not(target_os = "android"))]
    ime_reset_pending: Option<ImeResetOrigin>,
    /// Android: scheduler del IME con DOS fases independientes.
    ///
    /// * Obligación de petición: confirma la última llamada REAL a
    ///   `Window::set_ime_allowed(true|false)` con muestras acotadas
    ///   (`IME_PROBE_DELAY` 200 ms y luego `IME_WATCHDOG_INTERVAL` 250 ms,
    ///   hasta `IME_PROBE_SAMPLES`).
    /// * Watchdog: con el teclado VISIBLE (`keyboard_inset > 0`), foco de
    ///   ventana y renderer vivo, [`ApplicationHandler::about_to_wait`] lo
    ///   rearma cada `IME_WATCHDOG_INTERVAL` (250 ms). Detecta el cierre por
    ///   "atrás" sin evento nativo y se detiene al leer 0.
    ///
    /// El deadline más temprano sólo se usa para PROGRAMAR el `WaitUntil`;
    /// consumir una fase no destruye la otra. `Unavailable`/`Unknown` no son
    /// un cero: la obligación reintenta de forma acotada y el watchdog se
    /// detiene sin bucle. `Focused(true)`, `Resumed`, `Resized`,
    /// `ScaleFactorChanged` y la ingesta de insets mantienen el watchdog si
    /// hay una lectura válida con el IME visible; `Suspended`,
    /// `Focused(false)` y la pérdida del renderer cancelan todo. Ningún evento
    /// crea una obligación de petición: sólo un `set_ime_allowed` real.
    #[cfg(target_os = "android")]
    ime_probes: ImeProbeState,
    /// Estado reactivo (núcleo de signals): cola de notificaciones y
    /// receptores. Se drena SIEMPRE en el hilo UI, cuando el loop despierta
    /// con [`EngineEvent::StateDrain`] (ver `App::user_event`); el hook de
    /// despertar se instala en [`run`]/[`run_android`] antes de correr el
    /// loop y vive sobre el hub por defecto del proceso (los `Signal`s de
    /// `build_ui` comparten ese mismo hub).
    state: StateRuntime,
    /// Guarda de ligadura del hub a esta `App` (R03 §A.7): la crea el runner
    /// en el hilo del event loop antes de construir la `App` y se suelta en
    /// [`ApplicationHandler::exiting`] y en [`Drop`], de forma idempotente.
    /// `None` en `App`s construidas fuera de `run*` (tests/embedding).
    hub_binding: Option<HubBinding>,
    /// Celda de la sesión de tareas de esta `App` (§6.1/§10), compartida con
    /// su [`WidgetTree`].
    ///
    /// Nace `NotOpened` y la abre perezosamente la primera llamada a
    /// [`WidgetTree::task_session`] (ahí se crea el ejecutor por defecto, si
    /// hace falta). Se cierra UNA sola vez en [`ApplicationHandler::exiting`]
    /// o [`Drop`], pasando la celda a `Closed`; el cierre de la sesión ocurre
    /// fuera del lock de la celda. La sesión headless del proceso nunca se
    /// cierra desde aquí (I-31).
    task_session_cell: SharedSessionCell,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    /// Adaptador AccessKit (macOS): puente VoiceOver ⇄ árbol retenido.
    ///
    /// Se crea en [`ApplicationHandler::resumed`] justo después de crear la
    /// ventana (que nace oculta: `with_visible(false)` es precondición del
    /// crate, que paniquea si la ventana ya es visible) y vive hasta que se
    /// suelta la `App`. Los eventos del adaptador llegan como
    /// [`EngineEvent::A11y`] y se atienden en [`App::user_event`]; los
    /// `WindowEvent` crudos se le reenvían en
    /// [`ApplicationHandler::window_event`] porque `Adapter::process_event`
    /// debe verlos todos antes que la app.
    #[cfg(any(windows, target_os = "macos"))]
    a11y: Option<accesskit_winit::Adapter>,
    /// El adaptador recibió el árbol completo de esta activación.
    #[cfg(any(windows, target_os = "macos"))]
    a11y_initialized: bool,
    /// Proxy de eventos de usuario reservado para el adaptador AccessKit.
    ///
    /// `run` lo crea antes de correr el loop y lo guarda aquí: dentro de
    /// `resumed` solo hay `&ActiveEventLoop`, que NO puede crear proxies, y
    /// el adaptador exige uno en su construcción. `resumed` lo consume
    /// (`take`) al crear el adaptador.
    #[cfg(any(windows, target_os = "macos"))]
    a11y_proxy: Option<winit::event_loop::EventLoopProxy<EngineEvent>>,
    /// Handle del presenter nativo `NSMenu` de selección (W5c).
    ///
    /// Lo devuelve [`crate::macos_selection_menu::MacSelectionMenuPresenter::new`]
    /// al instalarlo en [`ApplicationHandler::resumed`] (ventana ya creada) y
    /// lo consume [`App::user_event`] al recibir
    /// [`EngineEvent::SelectionMenuWake`]. El handle solo agenda `openPending:`
    /// para una vuelta posterior del main run loop; el popup NO corre con
    /// `&mut App` ni toca el `WidgetTree`/registro W1. `true` = solo agendó
    /// (no hace falta frame); `false` = wake final/redundante (se marca
    /// `dirty` para que el pump drene).
    #[cfg(target_os = "macos")]
    mac_selection_menu: Option<crate::macos_selection_menu::MacSelectionMenuHandle>,
    /// Proxy reservado para el wake del presenter macOS.
    ///
    /// `run` lo crea antes del loop (en `resumed` no se pueden crear proxies)
    /// y [`App::install_mac_selection_menu`] lo clona al construir el
    /// presenter. Se conserva tras `WindowEvent::Destroyed` para permitir una
    /// reinstalación si winit entrega una ventana nueva; el teardown final
    /// (`exiting`/`Drop`) lo limpia.
    #[cfg(target_os = "macos")]
    mac_selection_menu_proxy: Option<winit::event_loop::EventLoopProxy<EngineEvent>>,
    /// Identidad del presenter W1 instalado para macOS.
    ///
    /// Se usa para retirar SOLO el presenter propio en el teardown. Un id
    /// viejo no puede tocar un presenter Android/macOS posterior.
    #[cfg(target_os = "macos")]
    mac_selection_menu_presenter: Option<crate::text_selection::SelectionMenuPresenterId>,
    /// Handle al store de semántica que alimenta el árbol AccessKit (macOS).
    ///
    /// Lo instala el llamador vía
    /// [`RuntimeOptions::with_semantics`](crate::config::RuntimeOptions::with_semantics)
    /// (opt-in; el motor no infiere semántica del estilo). Los clones del
    /// handle comparten un ÚNICO `SemanticStore` del hilo UI, así que las
    /// escrituras de la app llegan sin reinstalar nada. Mientras no se
    /// instale, `InitialTreeRequested` se responde con un store vacío
    /// (`project_semantics` emite solo el nodo raíz) para no dejar la
    /// petición de VoiceOver sin respuesta.
    semantics_handle: Option<crate::semantics::SemanticsHandle>,
    /// Revisión del árbol incluida en la última proyección publicada.
    semantics_revision: u64,
    /// Revisión del store semántico incluida en la última proyección.
    semantic_store_revision: u64,
    /// Adaptador Android instalado sobre la vista anfitriona de NativeActivity.
    #[cfg(all(target_os = "android", feature = "a11y-android"))]
    android_a11y: Option<crate::a11y_android::AndroidA11y>,
    #[cfg(all(target_os = "android", feature = "a11y-android"))]
    android_a11y_proxy: Option<winit::event_loop::EventLoopProxy<EngineEvent>>,
    /// Frame pendiente: hay estado que pintar y toca `request_redraw`.
    ///
    /// Se marca en `Resized`, `ScaleFactorChanged`, `Focused(true)`,
    /// `Occluded(false)`, en el arranque (`resumed`), en los reintentos del
    /// primer present ([`App::pending_show`]) y — desde la Fase 4 — cuando el
    /// input reporta `InputOutcome::repaint` (cambio de hover, click con
    /// handler, scroll efectivo — y desde la Fase 6, tecla consumida por un
    /// handler de teclado); `about_to_wait` lo consume pidiendo el
    /// redraw. Un `RedrawRequested` NO lo vuelve a marcar: el frame que pinta
    /// el estado actual basta. Sin superficie se conserva sin pedir nada
    /// ([`App::has_surface`]).
    dirty: bool,
    /// Superficie simulada: las pruebas no tienen GPU ni ventana.
    #[cfg(test)]
    surface_for_test: bool,
    /// Unidades restantes para pedir un redraw de asentamiento post-layout
    /// ([`POST_LAYOUT_SETTLE_BUDGET`]). Se renueva en [`App::mark_dirty`], que
    /// agrupa todas las peticiones EXTERNAS (eventos/input/resize/drain). El
    /// encadenado interno del post-layout consume sin renovar.
    post_layout_settle_budget: u32,
    /// Primera visibilidad de la ventana: intentos restantes para conseguir
    /// el primer present antes de mostrarla. `None` = ya mostrada.
    ///
    /// POR QUÉ: la ventana nace oculta (`with_visible(false)`) para que AppKit
    /// no la componga antes de que exista contenido (flash gris del arranque).
    /// Tras el primer `RedrawRequested` con present confirmado se llama
    /// `set_visible(true)` exactamente una vez: la primera imagen en pantalla
    /// ya está pintada. Si el frame se salta (superficie sin textura con la
    /// ventana oculta) se re-marca `dirty` y se reintenta; agotados
    /// [`FIRST_SHOW_MAX_ATTEMPTS`] intentos se muestra la ventana igualmente
    /// y `Focused(true)` completa el repintado.
    pending_show: Option<u32>,
    /// Primer error fatal encontrado tras arrancar; se devuelve desde [`run`].
    fatal: Option<EngineError>,
    /// Intentos restantes de recuperación del renderer
    /// ([`surface_recovery_decision`]). [`SURFACE_RECOVERY_BUDGET`] al
    /// arrancar; se decrementa con cada intento (`SurfaceLost` o
    /// `DeviceLost`) y se restaura con cada present exitoso
    /// ([`App::restore_surface_budget`]).
    surface_recovery_budget: u32,
    /// Handler de animación (F11): se MUEVE de [`EngineConfig::on_frame`] al
    /// construir ([`App::new`]; la config queda consumida, igual que
    /// `build_ui`). `None` = loop `Wait` clásico, bit-idéntico al flujo
    /// previo.
    on_frame: Option<FrameHandler>,
    /// Callback liviano por entrada/reentrada en foreground.
    on_resume: Option<ResumeHandler>,
    /// Handler de la fase POST-LAYOUT (B0-M03): se MUEVE de
    /// [`EngineConfig::on_post_layout`] al construir ([`App::new`]; la config
    /// queda consumida, mismo patrón que `on_frame`). `None` = no-op: sin
    /// handler el flujo clásico es bit-idéntico.
    ///
    /// Corre en `render_frame` tras `compute_layout` (solo si el layout
    /// corrió ese frame, ver [`should_run_post_layout`]) y antes de
    /// `build_scene`, con la geometría ya fresca. Contrato completo en
    /// [`crate::config::PostLayoutHandler`]: mutaciones paint-only se ven en
    /// la escena de este frame; las que dirtyan layout se re-procesan en el
    /// siguiente.
    on_post_layout: Option<PostLayoutHandler>,
    /// Handler de eventos IME: se MUEVE de [`EngineConfig::on_ime`] al
    /// construir (mismo patrón que `on_frame`/`on_post_layout`).
    ///
    /// * `None` (recomendado): [`Self::handle_ime_event`] enruta con
    ///   [`WidgetTree::dispatch_ime`] al editor enfocado con receptor.
    /// * `Some` (**modo manual**): solo se llama al handler; el motor NO
    ///   llama a `dispatch_ime` (evita commits duplicados). El llamador
    ///   decide el widget (ver [`crate::config::ImeHandler`]).
    on_ime: Option<ImeHandler>,
    /// `Instant` del frame anterior de animación. `None` hasta el primer
    /// handler (dt 0.0) y tras cada [`ApplicationHandler::suspended`] (el
    /// tiempo en background no cuenta como dt del frame siguiente).
    frame_last: Option<Instant>,
    /// `Instant` de arranque del motor (tomado en [`App::new`]): origen de
    /// `FrameInfo::elapsed`.
    frame_start: Instant,
    /// Frames de animación ya emitidos: origen de `FrameInfo::frame`.
    frame_count: u64,
    /// Observer de diagnóstico (F02): `None` en [`run`] clásico. Cuando existe,
    /// [`App::render_frame`] mide las etapas CPU y
    /// [`App::notify_frame_observer`] entrega UN [`FrameReport`] por intento
    /// válido, antes de `on_frame`.
    frame_observer: Option<FrameObserver>,
    #[cfg(windows)]
    on_window: Option<crate::config::WindowCallback>,
    /// Timings CPU del intento en curso. Se resetean al ENTRAR en cada
    /// `render_frame` para que un frame saltado no herede los del anterior; sin
    /// observer se quedan a cero y no se toma ningún `Instant`.
    attempt_timings: FrameTimings,
    /// ¿El intento actual llegó a `Renderer::render` y devolvió `Ok(_)`?
    ///
    /// Gatea el observer: solo se reportan frames presentados o saltados de
    /// verdad, nunca los early returns (sin renderer) ni los errores (fatales o
    /// recuperados con recreación).
    frame_attempt_valid: bool,
    /// Lector de insets de safe area vía JNI en Android. Se construye en
    /// [`run_android_with_options`] con los punteros de la `AndroidApp` (VM,
    /// activity y `sdk_version()`); no existe en desktop (`cfg`). El primer
    /// `read()` adjunta el hilo a la JVM y requiere la ventana ya existente,
    /// por eso la primera lectura se difiere al primer evento de ventana
    /// (`Resized`/`Resumed`/`Focused(true)`), no se hace aquí.
    #[cfg(target_os = "android")]
    insets_reader: Option<InsetsReader>,
    /// Clon de la `AndroidApp` para programar jobs JNI en el hilo Java desde
    /// el frame (p. ej. el contraste de las barras del sistema).
    #[cfg(target_os = "android")]
    android_app: Option<winit::platform::android::activity::AndroidApp>,
    /// Nivel de API Android leído UNA vez en [`run_android_with_options`] con
    /// `AndroidApp::sdk_version()`. Se guarda aquí para que el camino del frame
    /// (p. ej. [`Self::sync_android_system_bar_style`]) no vuelva a llamar a
    /// `sdk_version()`, que enlaza con `__system_property_read_callback` y
    /// rompería el enlazado de los bins que no arrastran ese símbolo.
    #[cfg(target_os = "android")]
    android_sdk_version: i32,
    /// Último estilo de barras Android efectivamente programado. Evita repetir
    /// el job JNI en cada frame cuando el estilo pedido no cambió.
    #[cfg(target_os = "android")]
    last_system_bar_style: Option<crate::system_bar::SystemBarStyle>,
    /// Política Android de ventana/contenido (ver [`AndroidWindowPolicy`]).
    ///
    /// Decide si el motor aplica los insets lógicos como padding de contenido
    /// de la raíz (`SafeArea`, default) o no (`EdgeToEdge`). La ventana se
    /// configura edge-to-edge en AMBOS casos para que el sistema no reserve
    /// barras por su cuenta y no haya doble reserva.
    #[cfg(target_os = "android")]
    android_window_policy: AndroidWindowPolicy,
    /// Estado compartido con el callback JNI que configura la ventana
    /// edge-to-edge en el hilo Java. `None` hasta que
    /// [`run_android_with_options`] lo instala (tests/host clásico).
    #[cfg(target_os = "android")]
    android_setup_state: Option<Arc<AtomicU8>>,
    /// ¿Ya se vio un inset de safe area distinto de cero tras el setup? Gatea
    /// el *poll* de convergencia de los primeros frames (ver
    /// [`ANDROID_INSETS_PROBE_BUDGET`]).
    #[cfg(target_os = "android")]
    android_insets_settled: bool,
    /// Frames de convergencia restantes para el primer inset no-cero.
    #[cfg(target_os = "android")]
    android_insets_probe: u32,
    /// Puente JNI Android del IME (transporte del protocolo
    /// [`crate::text_input`]). `None` = Activity sin `ImeNativeActivity`
    /// compatible: el motor conserva el camino legacy
    /// (`Window::set_ime_allowed`). Se instala en
    /// [`run_android_with_options`] tras crear la `App` y se destruye de forma
    /// EXPLÍCITA en [`ApplicationHandler::exiting`] y en [`Drop`] (el `Drop`
    /// del puente no hace limpieza Java).
    ///
    /// Un puente que falla cerrado (`poll` → `fail_closed`) se queda
    /// `Some` pero inerte: el motor NO vuelve al camino legacy en caliente
    /// (el fallo es explícito y fail-closed, no un fallback silencioso).
    #[cfg(target_os = "android")]
    android_ime: Option<AndroidImeBridge>,
    /// Handler y entrega de intents Android (TAREA 012-B). Existe en todas las
    /// plataformas para que `set_android_intent_handler` funcione en
    /// `build_ui`; solo Android le conecta un puente. Entrega en el hilo UI,
    /// tras el montaje, con la fase de contención `android_intent`.
    android_intents: crate::android_intent::IntentDispatcher,
    /// Estado de interfaz que guarda la plataforma (TAREA 013-F). Existe en
    /// todas las plataformas: cuenta los frames presentados y `build_ui` puede
    /// pedir los bytes. Solo Android lo conecta con `SaveState`/`Resume`.
    saved_state: crate::saved_state::SavedStateHost,
    /// Transporte JNI Android del menú nativo de selección (W2).
    ///
    /// `run_android_with_options` lo instala UNA vez (si la Activity expone
    /// `ActionModeNativeActivity`) junto al presenter W1; `None` = menú custom.
    /// El teardown explícito (`hide` + `enableSelectionActionMode(0)`) vive en
    /// [`App::teardown_android_action_mode`], llamado desde `exiting` y `Drop`.
    #[cfg(target_os = "android")]
    android_action_mode: Option<crate::android_action_mode::AndroidActionModeGuard>,
    /// Identidad del presenter W1 instalado (thread-local del hilo UI). Se
    /// usa para retirar SOLO el presenter propio; un id viejo no toca otro.
    #[cfg(target_os = "android")]
    android_action_mode_presenter: Option<crate::text_selection::SelectionMenuPresenterId>,
    /// Backend JNI Android del clipboard de texto plano.
    ///
    /// [`run_android_with_options`] lo instala UNA vez antes de correr el loop,
    /// reteniendo un clon de la `AndroidApp`; la `App` conserva el guard para
    /// el teardown explícito en [`ApplicationHandler::exiting`] y como red de
    /// seguridad en [`Drop`]. El gate arranca CERRADO y sólo
    /// `WindowEvent::Focused(true)` (foco REAL de ventana) lo abre;
    /// `Focused(false)`, [`ApplicationHandler::suspended`] y cualquier cierre
    /// lo cierran. `Resumed` por sí solo NO lo habilita: Android puede
    /// entregarlo sin foco real. Sin instalación (desktop nunca entra aquí) no
    /// hay estado ni cambio de comportamiento.
    #[cfg(target_os = "android")]
    android_clipboard: Option<crate::android_clipboard::AndroidClipboardGuard>,
    /// Hubo un panic contenido: no se vuelve a usar el árbol ni a llamar a la
    /// app (ver [`App::quarantine`]).
    #[cfg(any(target_os = "android", test))]
    quarantined: bool,
    /// Cierre de la Activity: en Android el loop solo termina por `Destroy`
    /// (ver [`crate::android_close`]).
    #[cfg(target_os = "android")]
    android_close: crate::android_close::CloseState,
    /// Pulsaciones de Back en curso en esta generación.
    #[cfg(target_os = "android")]
    back_presses: crate::android_back::BackPresses<winit::event::DeviceId>,
    /// BACK de Android 13+. Vive hasta `exiting`, también en cuarentena: ahí
    /// reintenta `finish()`.
    #[cfg(target_os = "android")]
    platform_back: Option<crate::android_platform_back::BackReceiver>,
    /// Receptor de los avisos de insets de Android; se suelta con el anterior.
    #[cfg(target_os = "android")]
    insets_receiver: Option<crate::android_platform_back::BackReceiver>,
    /// Avisos de insets fusionados, compartidos con el hilo principal Java.
    #[cfg(target_os = "android")]
    insets_signal: Arc<crate::android_insets_events::InsetsSignal>,
    /// Generación del motor en este proceso (0 hasta que el runner la asigna).
    #[cfg(target_os = "android")]
    android_generation: u64,
}

impl App {
    /// Construye la App sin opciones opt-in (camino de `run_android` y tests
    /// legacy). Mantiene un llamador real para no dejar código muerto.
    fn new(config: EngineConfig) -> Self {
        Self::new_with_options(config, RuntimeOptions::default())
    }

    /// Construye la App con observer F02; se conserva para los tests que
    /// ejercitan el dispatch sin pasar por [`RuntimeOptions`].
    #[cfg(test)]
    fn new_with_observer(config: EngineConfig, frame_observer: Option<FrameObserver>) -> Self {
        let options = match frame_observer {
            Some(observer) => RuntimeOptions::default().with_observer(observer),
            None => RuntimeOptions::default(),
        };
        Self::new_with_options(config, options)
    }

    /// Construye la App moviendo handlers de la config y las opciones opt-in
    /// (observer F02 y handle semántico) a su estado interno.
    fn new_with_options(mut config: EngineConfig, mut options: RuntimeOptions) -> Self {
        // El handler de animación (F11) se MUEVE de la config al estado de
        // la App: la config queda consumida (coherente con `build_ui`, que
        // se extrae en `resumed`).
        let on_frame = config.on_frame.take();
        let on_resume = config.on_resume.take();
        // Fase post-layout (B0-M03): mismo patrón — la config queda consumida.
        let on_post_layout = config.on_post_layout.take();
        // IME: mismo patrón — el handler vive en la App y la config queda
        // consumida.
        let on_ime = config.on_ime.take();
        // Política Android (opt-in): `SafeArea` por defecto. En desktop se
        // lee y se descarta (macOS no cambia); en Android se guarda para que
        // el frame aplique (o no) los insets como padding de raíz.
        #[cfg(target_os = "android")]
        let android_window_policy = options.android_window_policy();
        #[cfg(not(target_os = "android"))]
        let _ = options.android_window_policy();
        // Opciones opt-in: se EXTRAEN una sola vez (el `RuntimeOptions` queda
        // consumido). El observer habilita timings/snapshot; el handle
        // semántico solo se retiene en macOS (en otros hosts se descarta).
        let frame_observer = options.take_observer();
        let semantics_handle = config.semantics.take().or_else(|| options.take_semantics());
        // Los bindings reactivos son propiedad del árbol (contrato 2D §5): no
        // hace falta instalar un hook global de olvido.
        let tree = WidgetTree::new();
        // R03 §6.1/§10: la sesión de tareas es PEREZOSA. La `App` y su árbol
        // comparten la celda; el árbol la abre en la primera llamada a
        // `task_session` (creando el ejecutor por defecto solo si hace falta).
        // Así una `App` que nunca usa tareas no fija la `PoolConfig` del
        // proceso ni levanta workers.
        let task_session_cell: SharedSessionCell =
            Arc::new(std::sync::Mutex::new(SessionCell::NotOpened));
        // La sesión viaja también por el árbol: las closures de usuario
        // reciben `&mut WidgetTree`, no la `App` (decisión del orquestador).
        let mut tree = tree;
        tree.attach_task_session_cell(Arc::clone(&task_session_cell));
        if let Some(reduced) = reduced_motion_env_override() {
            tree.set_reduced_motion(reduced);
        }
        let app = Self {
            config,
            tree,
            input: InputState::new(),
            scene: Scene::new(),
            // F14b: desktop nunca escribe el store → insets en ceros
            // (`logical()` devuelve `[0.0; 4]`); Android los puebla en los
            // eventos de ventana de `run_android`.
            safe_area: SafeAreaStore::new(),
            ime_allowed_state: false,
            ime_commit_before_key: false,
            ime_request_seen: 0,
            #[cfg(not(target_os = "android"))]
            ime_cursor_area: None,
            #[cfg(not(target_os = "android"))]
            ime_reset_pending: None,
            #[cfg(target_os = "android")]
            ime_probes: ImeProbeState::default(),
            // Núcleo reactivo sobre el hub por defecto del proceso: la cola
            // se drena en el hilo UI vía `EngineEvent::StateDrain`.
            state: StateRuntime::new(),
            hub_binding: None,
            task_session_cell,
            window: None,
            renderer: None,
            // Accesibilidad (macOS): el adaptador se crea en `resumed` (tras
            // crear la ventana oculta). El handle semántico llega opt-in por
            // `RuntimeOptions`; sin él se mantiene el fallback de raíz.
            #[cfg(any(windows, target_os = "macos"))]
            a11y: None,
            #[cfg(any(windows, target_os = "macos"))]
            a11y_initialized: false,
            #[cfg(any(windows, target_os = "macos"))]
            a11y_proxy: None,
            // El presenter nativo de selección se instala en `resumed` (la
            // ventana debe existir); el proxy se reserva en `run`.
            #[cfg(target_os = "macos")]
            mac_selection_menu: None,
            #[cfg(target_os = "macos")]
            mac_selection_menu_proxy: None,
            #[cfg(target_os = "macos")]
            mac_selection_menu_presenter: None,
            semantics_handle,
            semantics_revision: u64::MAX,
            semantic_store_revision: u64::MAX,
            #[cfg(all(target_os = "android", feature = "a11y-android"))]
            android_a11y: None,
            #[cfg(all(target_os = "android", feature = "a11y-android"))]
            android_a11y_proxy: None,
            dirty: false,
            #[cfg(test)]
            surface_for_test: false,
            post_layout_settle_budget: POST_LAYOUT_SETTLE_BUDGET,
            pending_show: None,
            fatal: None,
            surface_recovery_budget: SURFACE_RECOVERY_BUDGET,
            on_frame,
            on_resume,
            on_post_layout,
            on_ime,
            frame_last: None,
            // Origen de `FrameInfo::elapsed`: arranca con el estado de la
            // App, antes de que el loop abra la ventana.
            frame_start: Instant::now(),
            frame_count: 0,
            frame_observer,
            #[cfg(windows)]
            on_window: options.on_window.take(),
            attempt_timings: FrameTimings::default(),
            frame_attempt_valid: false,
            #[cfg(target_os = "android")]
            insets_reader: None,
            #[cfg(target_os = "android")]
            android_app: None,
            #[cfg(target_os = "android")]
            android_sdk_version: 0,
            #[cfg(target_os = "android")]
            last_system_bar_style: None,
            #[cfg(target_os = "android")]
            android_window_policy,
            #[cfg(target_os = "android")]
            android_setup_state: None,
            #[cfg(target_os = "android")]
            android_insets_settled: false,
            #[cfg(target_os = "android")]
            android_insets_probe: ANDROID_INSETS_PROBE_BUDGET,
            // El puente IME se instala en `run_android_with_options` (antes de
            // correr el loop). Sin él se usa el camino legacy.
            #[cfg(target_os = "android")]
            android_ime: None,
            android_intents: crate::android_intent::IntentDispatcher::new(),
            saved_state: crate::saved_state::SavedStateHost::install(),
            // El presenter de menú nativo se instala en
            // `run_android_with_options` tras existir App/tree/proxy. Sin él
            // (legacy) el menú custom sigue siendo el camino.
            #[cfg(target_os = "android")]
            android_action_mode: None,
            #[cfg(target_os = "android")]
            android_action_mode_presenter: None,
            // El backend de clipboard se instala en `run_android_with_options`
            // (antes de correr el loop); aquí no hay instalación todavía y el
            // gate queda cerrado.
            #[cfg(target_os = "android")]
            android_clipboard: None,
            #[cfg(target_os = "android")]
            android_close: crate::android_close::CloseState::default(),
            #[cfg(target_os = "android")]
            back_presses: crate::android_back::BackPresses::default(),
            #[cfg(target_os = "android")]
            platform_back: None,
            #[cfg(target_os = "android")]
            insets_receiver: None,
            #[cfg(target_os = "android")]
            insets_signal: Arc::default(),
            #[cfg(any(target_os = "android", test))]
            quarantined: false,
            #[cfg(target_os = "android")]
            android_generation: 0,
        };
        // En macOS la preferencia del sistema ya está disponible al crear la
        // App (hilo principal). En Android `android_app` se instala después, en
        // `run_android_with_options`, que refresca justo tras fijarlo. En tests
        // no se consulta la plataforma para no depender del entorno del host.
        #[cfg(not(test))]
        let app = {
            let mut app = app;
            app.refresh_reduced_motion_preference();
            app
        };
        app
    }

    /// Preferencia de movimiento reducido del sistema, si la plataforma puede
    /// responder. En macOS requiere el hilo principal; en Android necesita que
    /// `run_android_with_options` ya haya fijado `android_app`.
    #[cfg(target_os = "macos")]
    fn platform_reduced_motion(&self) -> Option<bool> {
        crate::macos_motion::prefers_reduced_motion()
    }

    /// Variante Android: consulta `Settings.Global` vía JNI.
    #[cfg(target_os = "android")]
    fn platform_reduced_motion(&self) -> Option<bool> {
        self.android_app.as_ref().map(|app| {
            crate::android_motion::is_reduced_motion(app.vm_as_ptr(), app.activity_as_ptr())
        })
    }

    /// Plataformas sin preferencia de sistema disponible.
    #[cfg(not(any(target_os = "macos", target_os = "android")))]
    fn platform_reduced_motion(&self) -> Option<bool> {
        None
    }

    /// Preferencia efectiva: override por entorno, si no la plataforma.
    fn reduced_motion_preference(&self) -> Option<bool> {
        resolve_reduced_motion(
            reduced_motion_env_override(),
            self.platform_reduced_motion(),
        )
    }

    /// Aplica la preferencia al árbol SOLO si cambió.
    ///
    /// Se llama al crear la App, al reanudar (`resumed`) y al recuperar foco
    /// (`Focused(true)`). Un override por `UI_REDUCED_MOTION` sigue ganando.
    fn refresh_reduced_motion_preference(&mut self) {
        let Some(value) = self.reduced_motion_preference() else {
            return;
        };
        if self.tree.reduced_motion() != value {
            self.tree.set_reduced_motion(value);
        }
    }

    /// Resetea el estado de diagnóstico de un nuevo intento de frame.
    ///
    /// Se llama SIEMPRE al entrar en [`App::render_frame`], con o sin observer:
    /// así un frame saltado no hereda timings anteriores y el flag de intento
    /// válido arranca en `false`. Sin observer no toma relojes ni aloca nada.
    fn begin_frame_attempt(&mut self) {
        self.attempt_timings = FrameTimings::default();
        self.frame_attempt_valid = false;
    }

    /// ¿Hay observer y, por tanto, timings/snapshot F02 activos?
    fn timings_active(&self) -> bool {
        self.frame_observer.is_some()
    }

    /// Entrega el reporte del intento actual al observer, si existe.
    ///
    /// Solo se llama desde `RedrawRequested` cuando
    /// [`App::frame_attempt_valid`] es `true` y no hubo error fatal. El
    /// snapshot de [`crate::render_stats::RenderStats`] recorre los recursos
    /// vivos: se construye SOLO aquí, nunca en `run` clásico. Un panic del
    /// observer no se captura (mismo contrato que `FrameHandler`).
    fn notify_frame_observer(&mut self, presented: bool) {
        if self.frame_observer.is_none() {
            return;
        }
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let stats = renderer.render_stats();
        self.emit_frame_report(presented, stats);
    }

    /// Construye el [`FrameReport`] con los timings del intento y lo entrega.
    ///
    /// Separado de [`App::notify_frame_observer`] para poder testear el
    /// dispatch (y la semántica de `presented`/stats stale) sin GPU.
    fn emit_frame_report(&mut self, presented: bool, stats: crate::render_stats::RenderStats) {
        let timings = self.attempt_timings;
        if let Some(observer) = self.frame_observer.as_mut() {
            observer(FrameReport {
                presented,
                stats,
                timings,
            });
        }
    }

    /// Renderiza un frame, propagando errores fatales al estado de la app.
    ///
    /// Devuelve `true` solo si el frame llegó a **presentar** (ver
    /// [`crate::renderer::FrameOutcome`]); un frame saltado o un error
    /// devuelven `false`.
    ///
    /// # Contadores del árbol (Fase 4)
    ///
    /// * [`WidgetTree::needs_layout`] (estilo/estructura/viewport) →
    ///   `compute_layout`.
    /// * Fase POST-LAYOUT (B0-M03): tras el layout y antes de la escena, si
    ///   [`should_run_post_layout`] lo decide, corre
    ///   [`App::on_post_layout`] con geometría fresca.
    /// * Ese mismo frame, o [`WidgetTree::needs_scene`] (paint/scroll:
    ///   `layout_dirty` o `paint_dirty` avanzaron) → `build_scene`. Un scroll
    ///   o un cambio de color recomputan SOLO la escena: cero trabajo de
    ///   taffy y cero re-shapes de texto.
    ///
    /// Después el renderer rasteriza los glifos nuevos en su atlas con el
    /// [`crate::text::TextSystem`] del propio árbol y, en préstamo solo
    /// lectura, lee de él el `crate::texture::TextureStore` que resuelve
    /// los handles de `Paint::Texture` (los píxeles viven en el árbol, no
    /// en la escena).
    ///
    /// F02: con observer, este método mide `layout`/`scene` (CPU) y copia
    /// `pack`/`submit` del renderer. `frame_attempt_valid` queda en `true`
    /// SOLO si todo el intento devuelve `Ok` (presentado o saltado); el
    /// reporte se entrega después, en `RedrawRequested`, antes de `on_frame`.
    fn render_frame(&mut self, event_loop: &ActiveEventLoop) -> bool {
        // Cada intento arranca limpio: timings a cero y observer desarmado
        // hasta que el render real devuelva `Ok`. Sin observer esto es una
        // asignación barata y no se toma ningún reloj.
        self.begin_frame_attempt();
        #[cfg(feature = "qa-fault-injection")]
        if crate::qa_faults::take(crate::qa_faults::Fault::Render) {
            return self.handle_frame_error(EngineError::SurfaceValidation, false, event_loop);
        }
        // Menú nativo de selección (W1/W2): punto ÚNICO de drenaje por frame,
        // antes de IME/layout. El presenter solo encola desde Java; aquí se
        // valida token/owner y se aplica la acción/dismiss/fallback una vez.
        // Un evento válido puede quitar widgets (watcher): re-marcar `dirty`
        // pide el frame de asentado. Sin presenter es no-op.
        if self.poll_selection_menu() {
            self.mark_dirty();
        }
        // Android (puente JNI del IME): drena la mailbox Java ANTES de decidir
        // visibilidad y ANTES de los early returns sin renderer. Aplicar un
        // comando puede cambiar texto o pedir repintar: se re-marca `dirty`
        // para un frame extra (drenaje acotado, sin bucle). Sin puente es
        // no-op y el camino legacy no cambia.
        #[cfg(target_os = "android")]
        if self.poll_android_ime() {
            self.mark_dirty();
        }
        // R03-A (contrato §A.4): continuación del drenaje presupuestado. Si el
        // hub quedó con cursor o cola (p. ej. el `StateDrain` de
        // `user_event` agotó el presupuesto), se consume UN tramo por frame
        // aquí, antes de layout/pintado; el resto queda para el frame
        // siguiente, que se pide al final de `RedrawRequested`. Con el hub
        // ligado la continuación NO re-arma el wake: es este paso por frame el
        // que cede el loop entre tramos (input y pintado). `drain_ui` aplica
        // los jobs de binding ya encolados, igual que en `user_event`.
        if self.state.has_pending() {
            let _ = crate::state::binding::drain_ui(&self.state, &mut self.tree);
        }
        // Sincronización semántica por frame (contrato 2D §4.5): tras los
        // drenajes del frame (`drain_ui` en `user_event`, menú de selección e
        // IME) y ANTES de layout/pintado, haya o no lector de pantalla. Es
        // barata (una comparación) si el árbol no borró nada; sin handle no
        // hay nada que sincronizar y si el store está prestado se omite este
        // frame (sin panic). Préstamos disjuntos: `semantics_handle` y `tree`
        // son campos distintos y ambos por referencia compartida. Solo macOS:
        // en otras plataformas no existe `semantics_handle` (no hay store
        // instalado en `App`), así que no hay nada que sincronizar.
        if let Some(handle) = self.semantics_handle.as_ref() {
            let _ = handle.try_sync_removals(&self.tree);
        }
        // IME (teclado virtual): se resuelve por POLL al inicio del frame, no
        // por eventos de foco/teclado. El foco del árbol cambia desde input.rs
        // (clicks/teclas) y el flag `ime_active` lo marcan los controles de
        // texto; ambos son estado del árbol, así que el punto único de
        // decisión es "antes de pintar": si `focused == ime_active` difiere
        // del estado ya aplicado (o hay un serial de re-petición nuevo), se
        // llama a `set_ime_allowed` UNA vez. Abrir exige además foco real de
        // ventana. Se hace antes del early-return sin renderer para que una
        // transición pendiente no se pierda si la superficie aún no está
        // lista.
        self.sync_ime_state();
        // ANTES de cualquier trabajo de layout/escena: si el device ya está
        // perdido (`Renderer::device_lost`), pintar es inútil y cualquier
        // error posterior sería una consecuencia. Se entra en la misma senda
        // de recuperación que `SurfaceLost`, compartiendo presupuesto.
        if self
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.device_lost())
        {
            return self.handle_frame_error(EngineError::DeviceLost, true, event_loop);
        }

        let (width, height) = match &self.renderer {
            Some(renderer) => renderer.logical_size(),
            None => return false,
        };

        // Android: aplica (o retira) los insets de contenido de la raíz ANTES
        // del layout del frame, con el setup edge-to-edge ya resuelto. En
        // desktop este método no existe y el camino es bit-idéntico.
        #[cfg(target_os = "android")]
        {
            self.sync_android_root_insets();
            // Contraste de las barras del sistema: detecta un cambio pedido
            // por la app/config y programa el job JNI en el hilo Java.
            self.sync_android_system_bar_style();
            // Evitación del IME por defecto: el inset bottom EFECTIVO de la
            // raíz es `base + max(safe_bottom, keyboard)` (nunca la suma).
            // Se actualiza ANTES de `needs_layout`; un consumidor que reserva
            // por su cuenta (helpers `ui::ime`) llama a
            // `set_ime_auto_avoidance(false)` y aquí no hay efecto.
            self.sync_android_ime_avoidance();
        }

        // Layout perezoso: solo cuando el contador de layout o la viewport
        // (resize / cambio de DPI) lo exigen. La viewport es LÓGICA: el
        // renderer la deriva de su tamaño físico y su scale factor.
        let layout_clock = timing_start(self.timings_active());
        let viewport = Size { width, height };
        let needs_layout = self.tree.needs_layout(viewport);
        // `layout_ran` es la señal EXACTA de "hay geometría fresca": el
        // layout solo se computa cuando `needs_layout` y hay raíz. La fase
        // post-layout se guía por ella (ver `should_run_post_layout`).
        let layout_ran = match (needs_layout, self.tree.root()) {
            (true, Some(root)) => self.tree.compute_layout(root, viewport),
            _ => false,
        };
        // Fase POST-LAYOUT (B0-M03): tras `compute_layout` y ANTES de
        // `build_scene`. Dentro de `run_post_layout_hooks` corre primero el
        // clamp automático de scroll (1E D3) y después los hooks POR WIDGET
        // del árbol (p. ej. el autoscroll real del TextArea); luego el handler
        // app-level, para que overlays/scrollbars lean el scroll ya asentado.
        // El handler ve
        // `tree.layout(id)` del frame en curso y sus mutaciones paint-only
        // (set_paint/scroll) se empaquetan YA en la escena de este frame (el
        // chequeo `needs_scene` de abajo las recoge). Las mutaciones que
        // dirtyan layout NO re-entran aquí: se re-procesan en el SIGUIENTE
        // frame (estrategia acotada, sin ciclo layout→hook→layout dentro del
        // frame).
        let post_layout = should_run_post_layout(layout_ran);
        if post_layout {
            // `run_post_layout_hooks` incluye el clamp automático de scroll
            // (1E D3) como primer paso: punto único también para App.
            let _ = run_tree_post_layout_hooks(&mut self.tree, layout_ran);
        }
        // Evitación del IME por defecto (Android): one-shot de revelado con
        // geometría fresca. Corre DESPUÉS de los hooks por widget (p. ej. el
        // autoscroll del TextArea ya asentó su scroll interno) y ANTES del
        // handler app-level, que puede sobrescribirlo. Se invoca también en
        // frames sin layout nuevo para detectar un cambio de FOCO/teclado
        // (esos cambios solo marcan paint): el método interno comprueba
        // `needs_layout` y sus memos evitan frames quietos.
        #[cfg(target_os = "android")]
        self.tree.run_ime_avoidance_post_layout([width, height]);
        if post_layout {
            if let Some(handler) = self.on_post_layout.as_mut() {
                handler(&mut self.tree, [width, height]);
            }
            // Asentamiento acotado: si los hooks dirtyaron layout, pedir UN
            // redraw adicional (sin renovar el presupuesto) para que se
            // compute y la fase post-layout vuelva a correr. `about_to_wait`
            // consume `dirty` y llama a `request_redraw`; no se instala un
            // callback nuevo ni se hace un compute extra en el mismo frame.
            let needs_layout_after = self.tree.needs_layout(viewport);
            if take_post_layout_settle(&mut self.post_layout_settle_budget, needs_layout_after) {
                self.dirty = true;
            }
        }
        // Cambios diferidos (Fase 1D): si un drenado de `notify_change` agotó
        // su presupuesto, la cola FIFO conservó los eventos restantes. Este
        // punto de hooks por frame aplica un presupuesto nuevo y la avanza.
        // Si AÚN queda cola, hay que garantizar otra vuelta del event loop:
        // sin un proxy de drenado propio se usa `dirty` (redraw puntual), de
        // modo que los avisos no esperen a un evento externo. Con la cola
        // vacía NO se pide nada (no-op O(1) cuando no hay pendientes).
        //
        // El drenado corre DESPUÉS del settle de layout. Si un listener del
        // lote muta layout/escena y la cola queda vacía, el frame en curso ya
        // no puede recomputar esa geometría: se marca `dirty` (SIN renovar el
        // presupuesto de settle) para que `about_to_wait` pida otro frame. La
        // comparación es contra el estado PRE-drenado para no encadenar un
        // frame extra en cada layout/scroll que ya estaba sucio por el evento
        // en curso (así una cola vacía y un árbol limpio no piden nada).
        let layout_stale_before_drain = self.tree.needs_layout(viewport);
        let scene_stale_before_drain = self.tree.needs_scene();
        let _ = self.tree.drain_pending_changes();
        let tree_changed_by_drain = (!layout_stale_before_drain
            && self.tree.needs_layout(viewport))
            || (!scene_stale_before_drain && self.tree.needs_scene());
        if change_drain_requests_next_cycle(
            self.tree.change_dispatch_diagnostics().pending,
            tree_changed_by_drain,
        ) {
            self.dirty = true;
        }
        // `layout` es tiempo CPU REAL del bloque (chequeo + compute_layout +
        // post-layout). Si el early return de arriba lo saltó, quedó en 0: no
        // se finge trabajo completo.
        self.attempt_timings.layout = timing_elapsed(layout_clock);
        // Escena: el frame que recomputó layout la reconstruye SIEMPRE
        // (posiciones nuevas); fuera de eso, solo cuando el estado
        // (layout_dirty, paint_dirty) avanzó desde el último build.
        let scene_clock = timing_start(self.timings_active());
        if needs_layout || self.tree.needs_scene() {
            self.tree.build_scene(&mut self.scene);
        }
        self.attempt_timings.scene = timing_elapsed(scene_clock);
        // El rect del caret usa el layout final (y su posición absoluta,
        // incluida la cadena de scroll). Android no compila esta llamada:
        // winit 0.30 implementa set_ime_cursor_area como no-op allí.
        #[cfg(not(target_os = "android"))]
        self.sync_ime_cursor_area(viewport);
        if let Some(handle) = self.semantics_handle.as_ref() {
            let revision = self.tree.revision();
            let semantic_store_revision = handle.revision();
            if revision != self.semantics_revision
                || semantic_store_revision != self.semantic_store_revision
            {
                #[cfg(any(windows, target_os = "macos"))]
                {
                    let update = crate::a11y_macos::frame_update(
                        handle,
                        &self.tree,
                        self.window
                            .as_ref()
                            .map_or(1.0, |window| window.scale_factor()),
                    );
                    if self.a11y_initialized
                        && let Some(adapter) = self.a11y.as_mut()
                    {
                        crate::a11y_macos::send_frame_update(adapter, update);
                    }
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                let _update = handle.publish_tree(&self.tree);
                #[cfg(all(target_os = "android", feature = "a11y-android"))]
                if let Some(adapter) = self.android_a11y.as_mut() {
                    // Android can request a new initial tree on TalkBack
                    // activation/re-activation. Keep the activation snapshot
                    // complete even though the general publisher may emit a
                    // delta after its first frame.
                    let mut complete = handle
                        .with_store(|store| crate::semantics::project_semantics(&self.tree, store));
                    crate::semantics::scale_tree_update_bounds(
                        &mut complete,
                        self.window
                            .as_ref()
                            .map_or(1.0, |window| window.scale_factor()),
                        [0.0, 0.0],
                    );
                    adapter.update(complete);
                }
                self.semantics_revision = revision;
                self.semantic_store_revision = semantic_store_revision;
            }
        }

        // Borrow desacoplado por campos: `renderer` (mut), `tree` (mut por
        // el TextSystem: la rasterización de glifos nuevos lo consume) y
        // `scene`/`config` (compartidos). Campos disjuntos de `self`. F12:
        // el almacén de texturas TAMBIÉN sale de `tree`, y su préstamo es
        // SOLO LECTURA (`&TextureStore`; el renderer nunca lo muta — si
        // alguna firma lo pidiera `&mut`, el punto exacto es esta única
        // llamada). Como `&mut TextSystem` y `&TextureStore` salen del
        // MISMO campo `tree`, el reparto por campos disjuntos vive dentro
        // de `WidgetTree` (split borrow interno); este call site solo los
        // consume en la única llamada de draw del motor.
        let track_timings = self.timings_active()
            && self
                .renderer
                .as_ref()
                .is_some_and(Renderer::timings_enabled);
        let Some(renderer) = self.renderer.as_mut() else {
            return false;
        };
        let clear_color = self.config.clear_color;
        let (text_system, textures, canvases) = self.tree.render_systems();
        let result = renderer.render(&self.scene, clear_color, text_system, textures, canvases);
        // El device puede haberse perdido DURANTE el render (error no
        // capturado): se re-lee DESPUÉS para que la recuperación priorice la
        // recreación completa sobre cualquier error de superficie observado.
        let device_lost = renderer.device_lost();
        // `pack`/`submit` viven en el renderer y solo se leen con observer. El
        // acquire del surface queda fuera de ambas (ver docs de FrameTimings).
        let renderer_timings = if track_timings {
            Some(renderer.last_timings())
        } else {
            None
        };
        if let Some((pack, submit)) = renderer_timings {
            self.attempt_timings.pack = pack;
            self.attempt_timings.submit = submit;
        }
        match result {
            Ok(outcome) => {
                // Intento VÁLIDO: presentado o saltado de verdad. El observer
                // se invoca una vez en `RedrawRequested` (antes de on_frame).
                self.frame_attempt_valid = true;
                if outcome == FrameOutcome::Presented {
                    // Present confirmado: superficie VIVA — el presupuesto
                    // de recuperación se restaura (ver
                    // `restore_surface_budget`).
                    self.restore_surface_budget();
                    true
                } else {
                    false
                }
            }
            Err(err) => self.handle_frame_error(err, device_lost, event_loop),
        }
    }

    /// Aplica la política de recuperación a un error de frame.
    ///
    /// Si [`surface_recovery_decision`] decide `Recover`, suelta el renderer
    /// COMPLETO y lo re-crea al vuelo con [`App::recreate_renderer`] (el mismo
    /// helper que usa `resumed`), decrementando el presupuesto compartido
    /// [`SURFACE_RECOVERY_BUDGET`] — aplica por igual a `SurfaceLost` y a
    /// `DeviceLost`. Si decide `Fatal`, propaga `err` a `App::fatal` y sale
    /// del loop.
    ///
    /// Devuelve SIEMPRE `false`: el frame cuenta como saltado, tanto si se
    /// recuperó (`dirty` re-marcado, el próximo redraw repinta todo) como si
    /// la app va a terminar.
    fn handle_frame_error(
        &mut self,
        err: EngineError,
        device_lost: bool,
        event_loop: &ActiveEventLoop,
    ) -> bool {
        let decision =
            surface_recovery_decision(Some(&err), self.surface_recovery_budget, device_lost);
        if matches!(decision, RecoveryDecision::Recover(_))
            && let Some(window) = self.window.clone()
        {
            self.surface_recovery_budget -= 1;
            match self.recreate_renderer(window, event_loop) {
                Ok(()) => {
                    // Frame saltado con re-create: el próximo redraw repinta
                    // TODO sobre el renderer nuevo (`uploaded_key` arranca en
                    // None y el atlas se re-rasteriza del TextSystem).
                    self.mark_dirty();
                    // Android: `recreate_renderer` canceló los sondeos; si el
                    // store conserva el teclado visible se rearma SÓLO el
                    // watchdog. La obligación de petición no se resucita.
                    #[cfg(target_os = "android")]
                    {
                        let focused = self
                            .window
                            .as_ref()
                            .is_some_and(|window| window.has_focus());
                        self.ensure_ime_probes(Instant::now(), focused);
                    }
                }
                Err(recreation) => self.abort(recreation, event_loop),
            }
        } else {
            self.abort(err, event_loop);
        }
        false
    }

    /// Guarda el PRIMER error fatal; los posteriores son consecuencia suya y
    /// solo se registran.
    fn record_fatal(&mut self, err: EngineError) {
        if self.fatal.is_some() {
            eprintln!("[engine] error posterior al fatal (ignorado): {err}");
        } else {
            self.fatal = Some(err);
        }
    }

    /// Termina la app por un error irrecuperable.
    ///
    /// Escritorio: sale del loop. Android: suelta el renderer, pide
    /// `Activity.finish()` y sigue atendiendo el ciclo de vida hasta `Destroy`;
    /// el runner devuelve el error entonces.
    fn abort(&mut self, err: EngineError, event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "android")]
        eprintln!(
            "[android-close] gen={} fatal: {err}",
            self.android_generation
        );
        self.record_fatal(err);
        self.close(event_loop);
    }

    /// Entrega los intents pendientes al handler de la app y pide un frame si
    /// entregó alguno (el handler pudo cambiar el árbol o el estado).
    #[cfg(any(target_os = "android", test))]
    fn drain_android_intents(&mut self) -> crate::android_intent::DrainReport {
        let report = self.android_intents.drain(&mut self.tree);
        if report.delivered > 0 {
            self.mark_dirty();
        }
        report
    }

    #[cfg(any(target_os = "android", test))]
    fn generation(&self) -> u64 {
        #[cfg(target_os = "android")]
        return self.android_generation;
        #[cfg(not(target_os = "android"))]
        0
    }

    /// Retira la `App` de servicio tras un panic contenido.
    ///
    /// Su estado puede estar a medias, así que NO se dibuja, ni se drena, ni se
    /// llama a la app, ni se recorre el árbol. Se suelta ya lo que no puede
    /// esperar a `Destroy`: la superficie (muere con la ventana), el hub, los
    /// puentes JNI y los guardados. Cada paso va contenido por separado para
    /// que el fallo de uno no impida los demás. El resto se suelta al terminar
    /// el loop.
    #[cfg(any(target_os = "android", test))]
    fn quarantine(&mut self, panic: &crate::android_panic::ContainedPanic) {
        let generation = self.generation();
        eprintln!("[android-panic] gen={generation} {panic}");
        self.record_fatal(EngineError::Panicked(panic.to_string()));
        if std::mem::replace(&mut self.quarantined, true) {
            return; // Falló un paso del propio cierre.
        }
        // Antes de soltar el árbol: lo que se guarde desde ahora es vacío y el
        // próximo arranque empieza limpio.
        self.saved_state.poison();
        self.tree.abandon();
        self.dirty = false;
        #[cfg(target_os = "android")]
        crate::android_close::mark_unusable(generation);
        let mut step = |phase: &'static str, run: &mut dyn FnMut(&mut Self)| {
            if let Err(panic) = crate::android_panic::contain(phase, || run(self)) {
                eprintln!("[android-panic] gen={generation} cuarentena, {panic}");
            }
        };
        step("persistencia", &mut |_| {
            let discarded = crate::state::persistence::discard_uncaptured();
            eprintln!("[android-panic] unsaved states discarded={discarded}");
        });
        // TAREA 010-C: las tareas de una generación comprometida se cancelan
        // ya; el cierre no espera y `exit_quarantined` no lo repite.
        step("tareas", &mut |app| {
            let _ = app.close_owned_task_session();
        });
        step("renderer", &mut |app| drop(app.renderer.take()));
        step("hub", &mut |app| drop(app.hub_binding.take()));
        // Sin más callbacks de intents en esta generación; lo pendiente se
        // descarta y Java deja de enviar.
        step("intents", &mut |app| {
            app.android_intents.shutdown();
        });
        #[cfg(target_os = "android")]
        {
            step("clipboard", &mut Self::teardown_android_clipboard);
            step("action mode", &mut |app| {
                if let Some(mut guard) = app.android_action_mode.take() {
                    guard.destroy();
                }
            });
            step("ime", &mut |app| {
                if let Some(mut bridge) = app.android_ime.take() {
                    bridge.destroy();
                }
            });
            step("finish", &mut Self::request_android_close);
        }
    }

    /// `suspended` en cuarentena: solo termina de publicar lo capturado.
    #[cfg(any(target_os = "android", test))]
    fn suspend_quarantined(&mut self) {
        let report = crate::state::persistence::flush_captured();
        if !report.is_completed() {
            eprintln!("[persistence] quarantined: guardado incompleto: {report:?}");
        }
    }

    /// `exiting` en cuarentena: guardados y sesión de tareas, sin tocar el
    /// árbol. Idempotente, también si `exiting` ya había hecho una parte.
    #[cfg(any(target_os = "android", test))]
    fn exit_quarantined(&mut self) {
        #[cfg(target_os = "android")]
        {
            self.platform_back = None;
            self.insets_receiver = None;
            let _ = self.android_close.destroy_received();
            crate::system_bar::reset_requested();
        }
        eprintln!(
            "[android-panic] gen={} quarantined teardown ts_ms={}",
            self.generation(),
            unix_millis(SystemTime::now())
        );
        self.suspend_quarantined();
        self.close_owned_task_session();
    }

    /// Cierra la app: fin del loop en escritorio, `finish()` en Android.
    fn close(&mut self, event_loop: &ActiveEventLoop) {
        if EXIT_LOOP_ON_CLOSE {
            event_loop.exit();
        }
        #[cfg(target_os = "android")]
        self.request_android_close();
    }

    /// ¿Hay que dejar de pintar, animar y atender input?
    #[cfg(target_os = "android")]
    fn stopped(&self) -> bool {
        self.quarantined || self.android_close.halted()
    }

    /// ¿Sigue sin aceptarse el cierre de una app que ya no funciona?
    #[cfg(target_os = "android")]
    fn close_needs_retry(&self) -> bool {
        self.android_close.wants_retry() || (self.quarantined && !self.android_close.halted())
    }

    /// Pide el cierre de la Activity (una sola vez por cierre aceptado).
    #[cfg(target_os = "android")]
    fn request_android_close(&mut self) {
        use crate::android_back::{ActivityCall, call_activity};
        use crate::android_close::{CloseOutcome, CloseReason};
        let reason = if self.fatal.is_some() {
            CloseReason::Fatal
        } else {
            CloseReason::Back
        };
        let app = self.android_app.as_ref();
        let outcome = self.android_close.request(reason, || {
            app.is_some_and(|app| {
                call_activity(app.vm_as_ptr(), app.activity_as_ptr(), ActivityCall::Finish)
            })
        });
        eprintln!(
            "[android-close] gen={} close reason={reason:?} outcome={outcome:?} phase={:?} ts_ms={}",
            self.android_generation,
            self.android_close.phase(),
            unix_millis(SystemTime::now())
        );
        if reason == CloseReason::Fatal {
            crate::android_close::mark_unusable(self.android_generation);
        }
        if outcome == CloseOutcome::Requested {
            crate::android_close::mark_closing(self.android_generation);
        }
        if self.android_close.wants_retry()
            && let Some(app) = self.android_app.as_ref()
        {
            crate::android_close::finish_from_java(app);
        }
        if self.android_close.halted() {
            // Cierre aceptado: se deja de recibir intents en esta generación.
            self.android_intents.shutdown();
            // Nada más que pintar: la ventana conserva su último frame
            // mientras Android la retira.
            self.dirty = false;
            self.cancel_ime_probes("closing");
            if self.fatal.is_some() {
                self.renderer = None;
            }
        }
    }

    /// Restaura el presupuesto de recuperación de superficie tras un present
    /// exitoso: una superficie que presenta bien está VIVA, así que los
    /// intentos gastados en episodios anteriores (hotplug, suspend/resume)
    /// no deben condicionar los futuros. Sin esto, ocho incidentes lejanos en
    /// el tiempo matarían la app en el noveno aunque cada uno se hubiera
    /// curado.
    fn restore_surface_budget(&mut self) {
        self.surface_recovery_budget = SURFACE_RECOVERY_BUDGET;
    }

    /// Suelta el renderer actual y re-crea uno NUEVO sobre `window`
    /// (device + surface + pipelines frescos, ~ms).
    ///
    /// Helper compartido por los DOS caminos de re-creación:
    ///
    /// * Recuperación de `SurfaceLost`/`DeviceLost` en `render_frame`
    ///   ([`surface_recovery_decision`], vía [`App::handle_frame_error`]).
    /// * Reanudación tras `suspended` en [`ApplicationHandler::resumed`]
    ///   (Android: el NativeWindow muere en cada background).
    ///
    /// El `WidgetTree`, el input y la escena sobreviven: el renderer nuevo
    /// arranca con `uploaded_key = None` y atlas vacío, así que el próximo
    /// frame re-subye toda la escena. En error, devuelve el error SIN tocar
    /// `self.fatal`: la decisión de salir del loop es del caller.
    fn recreate_renderer(
        &mut self,
        window: Arc<Window>,
        event_loop: &ActiveEventLoop,
    ) -> Result<(), EngineError> {
        // Android: sin superficie no hay frame ni sondeos posible. Se cancelan
        // TODAS las fases aquí (cubre `SurfaceLost`/`DeviceLost` y
        // `Suspended`); el caller rearma SÓLO el watchdog con
        // `ensure_ime_probes` si el teclado sigue visible. Una obligación de
        // petición cancelada por el recovery NO se resucita: no hay
        // `fake pending` ni reinicio de presupuesto; hará falta una nueva
        // llamada real a `set_ime_allowed`.
        #[cfg(target_os = "android")]
        self.cancel_ime_probes("renderer_lost");
        self.renderer = None;
        match Renderer::new(window, event_loop.owned_display_handle()) {
            Ok(mut renderer) => {
                // F02: TODA creación de renderer hereda el gating de timings
                // del observer (arranque y recovery, mismo punto).
                renderer.set_timings_enabled(self.frame_observer.is_some());
                self.renderer = Some(renderer);
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Avanza la primera visibilidad tras un `RedrawRequested`.
    ///
    /// Devuelve `true` si toca llamar `window.set_visible(true)` AHORA:
    ///
    /// * Con present confirmado: se muestra la ventana ya pintada (una sola
    ///   vez, el flag pasa a `None`).
    /// * Con el frame saltado y sin intentos: fallback de seguridad, se
    ///   muestra igualmente para no dejar nunca una ventana invisible
    ///   (`Focused(true)` repintará en cuanto se active).
    ///
    /// Con el frame saltado y aún con intentos, re-marca `dirty` para
    /// reintentar el present en el siguiente redraw y devuelve `false`.
    /// Fuera del arranque (`None`) no hace nada: un frame saltado es
    /// coyuntural y el próximo evento de ventana repinta.
    fn advance_first_show(&mut self, presented: bool) -> bool {
        let Some(remaining) = &mut self.pending_show else {
            return false; // ventana ya mostrada: event-driven puro.
        };
        if presented {
            self.pending_show = None;
            return true;
        }
        if *remaining == 1 {
            self.pending_show = None;
            return true; // fallback: mejor visible sin pintar que invisible.
        }
        *remaining -= 1;
        self.mark_dirty(); // reintentar el present en el siguiente redraw.
        false
    }

    /// Ejecuta el handler de animación tras completar el frame (F11).
    ///
    /// Con [`App::on_frame`] vacío es un no-op: el flujo clásico queda
    /// intacto. Con handler: calcula la [`FrameInfo`] del frame (dt desde el
    /// frame anterior, elapsed desde el arranque, número de frame), AVANZA
    /// los contadores (`frame_count`, `frame_last`) y lo invoca sobre el
    /// árbol. Si devuelve `true` pide el siguiente redraw (encadenamiento);
    /// si devuelve `false` el loop vuelve a dormir en `Wait` hasta el
    /// próximo evento externo.
    ///
    /// El handler puede mutar el árbol (dirty flags): ese mutate se recoge
    /// en el PRÓXIMO `RedrawRequested`, donde `render_frame` re-computa
    /// layout/escena como hoy. Corre en CADA `RedrawRequested` (también en
    /// un frame saltado del arranque: los reintentos del primer present
    /// siguen su propio camino vía `dirty` y no interfieren). Un panic del
    /// handler no se captura: es el contrato del engine.
    ///
    /// Devuelve si hay que pedir el frame siguiente. Sin superficie no se
    /// encadena: nada frena esos frames (no hay present) y girarían hasta que
    /// Android la cree. `resumed` pide el primero y la cadena sigue desde ahí.
    fn run_frame_handler(&mut self) -> bool {
        let has_surface = self.has_surface();
        let Some(handler) = self.on_frame.as_mut() else {
            return false; // sin handler de animación: loop `Wait` clásico.
        };
        let now = Instant::now();
        // F14a: viewport LÓGICA real del frame (la misma que usa el layout:
        // `Renderer::logical_size`, px lógicos). En Android suspendido el
        // renderer no existe (superficie muerta) y no hay viewport que
        // reportar: ceros, el mismo valor neutro de `FrameInfo::default()`;
        // el primer frame tras `resumed` ya la lleva real.
        let viewport = match self.renderer.as_ref() {
            Some(renderer) => {
                let (width, height) = renderer.logical_size();
                [width, height]
            }
            None => [0.0; 2],
        };
        // F14b: insets lógicos del frame (ceros en desktop; en Android se
        // refrescan en los eventos de ventana antes de este redraw). El
        // teclado virtual vive en su propio canal del store
        // (`SafeAreaStore::keyboard_inset`): la safe area no cambia cuando
        // aparece el IME.
        let safe_area = self.safe_area.logical();
        self.tree.set_root_system_insets(safe_area);
        // Teclado virtual: canal INDEPENDIENTE del store (px lógicos). En
        // desktop siempre 0; en Android lo puebla el poll de insets.
        let keyboard_inset = self.safe_area.keyboard_inset();
        let info = frame_info(
            self.frame_last,
            self.frame_start,
            now,
            self.frame_count,
            viewport,
            safe_area,
            keyboard_inset,
        );
        self.frame_count += 1;
        self.frame_last = Some(now);
        // Préstamos por campos disjuntos (patrón del archivo): `handler`
        // toma `on_frame` y la llamada pasa `tree` — el borrow checker lo
        // acepta con locals directos.
        handler(&mut self.tree, info) && has_surface
    }

    /// Vuelta del event loop, sin tocar la ventana: sondea los temporizadores
    /// en `now` y decide hasta cuándo dormir y si toca pedir un frame.
    ///
    /// Sin superficie nada puede pintarse, así que:
    ///
    /// * `dirty` se conserva pero no se pide el frame. La escena solo se limpia
    ///   al construirla, y `render_frame` no llega ahí sin renderer: pedirlo
    ///   repetiría la vuelta sin fin. Lo pide `resumed`, que marca `dirty`
    ///   siempre que recrea el renderer.
    /// * Las animaciones no despiertan el loop. Son función del reloj, no del
    ///   número de vueltas: al volver saltan al instante que les toca.
    ///
    /// Los demás temporizadores ya se cancelan o retienen en `suspended`.
    fn run_turn(&mut self, now: Instant) -> LoopTurn {
        self.tree.set_clock_now(now);
        // Un callback pudo ocultar el destino de un gesto: se cancela aquí, sin
        // esperar otro evento. Sin cambios es una comparación.
        if self.input.cancel_lost_targets(&mut self.tree) {
            self.mark_dirty();
        }
        // Long press (S0): se sondea en CADA vuelta del loop (incluido el
        // despertar del `WaitUntil`). Sin deadline pendiente es no-op y no
        // pide frame: el timer IME y el long press comparten el scheduling.
        self.poll_long_press(now);
        // Fling táctil: mismo criterio. Sin deadline pendiente es no-op; con
        // él integra un tick y solo marca dirty si el offset cambió.
        self.poll_scroll_fling(now);
        // Autoscroll de editores (E3): mismo patrón; `scroll_by` + `on_tick`.
        if self.tree.poll_autoscroll(now) {
            self.mark_dirty();
        }
        #[cfg(target_os = "android")]
        {
            let due = self.ime_probes.take_due(now);
            if due.request || due.watchdog {
                // Préstamo temporal: `poll_ime_insets` toma `&mut self`; el
                // scale se copia antes (evita E0502).
                let scale = self
                    .window
                    .as_ref()
                    .map(|window| window.scale_factor() as f32);
                if let Some(scale) = scale {
                    let env = ImeProbeEnv {
                        allow: self.ime_allowed_state,
                        window_focused: self
                            .window
                            .as_ref()
                            .is_some_and(|window| window.has_focus()),
                        renderer_alive: self.renderer.is_some(),
                    };
                    let outcome = self.poll_ime_insets(scale);
                    self.publish_keyboard_visible(env.window_focused);
                    let ime = outcome.map_or(ImeChannel::Unavailable, |outcome| outcome.ime);
                    self.ime_probes.observe(due, ime, env, now);
                    // Diagnóstico filtrado: cambio real, canal inválido o
                    // parada. Un tick válido sin cambios es silencioso.
                    let changed = outcome.map(|outcome| outcome.changed);
                    let idle = matches!(self.ime_probes.loop_wake(), ImeLoopWake::Wait);
                    if changed != Some(false) || ime.known_px().is_none() || idle {
                        let safe_area = self.safe_area.logical();
                        let keyboard_inset = self.safe_area.keyboard_inset();
                        let viewport = self
                            .renderer
                            .as_ref()
                            .map(Renderer::logical_size)
                            .unwrap_or((0.0, 0.0));
                        eprintln!(
                            "[ime-probe] poll due={due:?} changed={changed:?} ime={ime:?} \
                             keyboard_inset={keyboard_inset} safe_area={safe_area:?} \
                             viewport={viewport:?} scale={scale} request={:?} \
                             next_deadline={:?}",
                            self.ime_probes.request_kind(),
                            self.ime_probes.next_deadline()
                        );
                    }
                } else {
                    // Sin ventana no hay insets que leer: se cancelan las
                    // fases para no dejar un `WaitUntil` vencido.
                    self.cancel_ime_probes("no_window");
                }
            }
        }
        // Wakes del árbol: entrega de los vencidos con el reloj de esta vuelta.
        // La entrega NO marca dirty por sí sola (spec D4): solo se pide frame
        // si tras entregar algo la escena quedó obsoleta. Comprobar la escena
        // DESPUÉS (y no exigir que estuviera limpia antes) es necesario: si ya
        // estaba obsoleta al entrar, igual hace falta repintarla.
        if self.tree.deliver_due_wakes(now) > 0 && self.tree.needs_scene() {
            self.mark_dirty();
        }
        // Animaciones y transiciones declarativas (fases 1-2): integra el
        // frame con el reloj de esta vuelta. Sin nada activo es un no-op
        // O(1); con cambios reales pide redraw. Los width/height invalidan
        // layout y los colores solo escena, siguiendo el mismo contrato que
        // las mutaciones públicas.
        let animations_changed = self.tree.advance_animations(now);
        // Fase 5: entrega de eventos FUERA de los préstamos de `advance_*`.
        // Un callback puede animar/cancelar/eliminar widgets y dejar la escena
        // obsoleta; `needs_scene` cubre layout y paint.
        self.tree.dispatch_animation_events();
        self.tree.dispatch_transition_events();
        if animations_changed || self.tree.needs_scene() {
            self.mark_dirty();
        }
        // Deadline combinado: el más temprano entre el timer IME (solo
        // Android), el long press táctil y el fling táctil (host y Android).
        // Sin ninguno, SIEMPRE `Wait`: nunca se deja un `WaitUntil` vencido
        // girando en CPU ni se instala `Poll`.
        #[cfg(target_os = "android")]
        let ime_deadline = self.ime_probes.next_deadline();
        #[cfg(not(target_os = "android"))]
        let ime_deadline = None;
        let has_surface = self.has_surface();
        let animation_deadline = if has_surface {
            self.tree.next_animation_deadline()
        } else {
            None
        };
        let deadline = earliest_deadline(
            ime_deadline,
            self.input.next_touch_long_press_deadline(),
            self.input.next_scroll_fling_deadline(),
            self.tree.next_autoscroll_deadline(),
        )
        .into_iter()
        .chain(self.tree.next_wake_deadline())
        .chain(animation_deadline)
        .min();
        LoopTurn {
            deadline,
            redraw: has_surface && std::mem::take(&mut self.dirty),
        }
    }

    /// ¿Hay superficie donde pintar?
    ///
    /// En Android falta entre `suspended` y `resumed`, y ese tramo incluye el
    /// que va de `onResume` a la creación de la ventana nativa: el loop ya
    /// entrega `RedrawRequested` pero `render_frame` sale sin construir la
    /// escena. Pedir frames ahí no avanza nada y no hay present que los frene,
    /// así que el loop giraría sin descanso.
    fn has_surface(&self) -> bool {
        #[cfg(test)]
        if self.surface_for_test {
            return true;
        }
        self.renderer.is_some()
    }

    /// Arma la obligación de petición del IME tras una llamada REAL a
    /// `Window::set_ime_allowed`. Solo Android.
    ///
    /// `SHOW_IMPLICIT` en winit 0.30.13/android-activity 0.6.1 hace la
    /// petición asíncrona y el inset puede publicarse varios frames después,
    /// sin evento nativo (NativeActivity sin glue Java no emite
    /// `WindowEvent::Ime` ni necesariamente un resize). La obligación es
    /// ACOTADA (`IME_PROBE_SAMPLES`): primera muestra a [`IME_PROBE_DELAY`] y
    /// las siguientes a `IME_WATCHDOG_INTERVAL`. Una nueva llamada real
    /// reemplaza la obligación anterior (no se mezclan presupuestos); el
    /// watchdog visible es una fase aparte y no se toca aquí.
    ///
    /// Diagnóstico `[ime-probe]`: solo booleanos, estado y timestamps; nunca
    /// texto de la app.
    #[cfg(target_os = "android")]
    fn arm_ime_request(&mut self, allow: bool, applied_before: bool) {
        let now = Instant::now();
        let kind = if allow {
            ImeProbeKind::Opening
        } else {
            ImeProbeKind::Closing
        };
        self.ime_probes.arm_request(kind, now);
        let transition = allow != applied_before;
        eprintln!(
            "[ime-probe] request kind={kind:?} allow={allow} transition={transition} \
             previous_applied={applied_before} next_deadline={:?}",
            self.ime_probes.next_deadline()
        );
    }

    /// Mantiene la vigilancia visible tras un evento o una lectura válida.
    ///
    /// Puntos de uso: `Resized`, `ScaleFactorChanged`, `Focused(true)`,
    /// `Resumed` (también con el renderer ya vivo), la ingesta de
    /// `sync_android_root_insets` y la recuperación del renderer tras
    /// `SurfaceLost`/`DeviceLost`. `window_focused` lo pasa el caller:
    /// `Focused(true)` aporta `true` (el evento ES la ganancia de foco).
    ///
    /// Regla ESTRICTA: sólo arma el watchdog si el teclado está VISIBLE y hay
    /// foco/renderer; NO crea una obligación `Opening`/`Closing` desde cero ni
    /// reinicia `samples_left`. Las obligaciones sólo nacen de una llamada
    /// real a `set_ime_allowed` (`arm_ime_request`). Sin foco o sin renderer
    /// no crea timers.
    ///
    /// Diagnóstico `[ime-probe]`: una línea de arranque por episodio, nunca
    /// una por tick.
    #[cfg(target_os = "android")]
    fn ensure_ime_probes(&mut self, now: Instant, window_focused: bool) {
        let env = ImeProbeEnv {
            allow: self.ime_allowed_state,
            window_focused,
            renderer_alive: self.renderer.is_some(),
        };
        let keyboard_inset = self.safe_area.keyboard_inset();
        let had_deadline = self.ime_probes.next_deadline().is_some();
        self.ime_probes.ensure(env, keyboard_inset, now);
        if !had_deadline && let Some(deadline) = self.ime_probes.next_deadline() {
            eprintln!(
                "[ime-probe] wake start keyboard_inset={keyboard_inset} allow={} \
                 focused={} renderer={} next={deadline:?}",
                env.allow, env.window_focused, env.renderer_alive
            );
        }
    }

    /// Cancela TODAS las fases del IME (foco perdido, suspensión, renderer
    /// fuera).
    ///
    /// Una línea por cancelación real (nunca por tick). Sin deadlines no hay
    /// poll ni redraw y `about_to_wait` vuelve a `ControlFlow::Wait`. Este
    /// método no toca `ime_allowed_state` ni `ime_request_seen`.
    #[cfg(target_os = "android")]
    fn cancel_ime_probes(&mut self, reason: &str) {
        let request = self.ime_probes.request_kind();
        let watchdog = self.ime_probes.watchdog_deadline();
        if request.is_none() && watchdog.is_none() {
            return;
        }
        self.ime_probes.cancel_all();
        eprintln!("[ime-probe] cancel reason={reason} request={request:?} watchdog={watchdog:?}");
    }

    /// Android: drena la mailbox del puente IME y publica los frames del
    /// árbol en Java.
    ///
    /// Se llama al INICIO de [`Self::render_frame`], antes de
    /// [`Self::sync_ime_state`] y antes de los early returns sin renderer:
    /// los comandos que llegan por el callback nativo (que solo encola y
    /// despierta) se aplican en el hilo UI y sus snapshots salen en el mismo
    /// turno, con el árbol mutable. `scale_factor` se toma de la ventana y se
    /// pasa tal cual: v1 del protocolo NO transporta `cursor_rect` (el puente
    /// lo ignora; ver su documentación).
    ///
    /// Devuelve `true` si alguna operación cambió texto o pidió repintar; el
    /// caller re-marca `dirty` (un frame extra, nunca un bucle: el drenaje
    /// está acotado por `MAX_INCOMING_PER_POLL`/`MAX_OUTGOING_PER_POLL`).
    /// Sin puente (`None`) es un no-op: el camino legacy no cambia.
    #[cfg(target_os = "android")]
    fn poll_android_ime(&mut self) -> bool {
        let scale_factor = self
            .window
            .as_ref()
            .map(|window| window.scale_factor() as f32)
            .unwrap_or(1.0);
        let Some(bridge) = self.android_ime.as_mut() else {
            return false;
        };
        bridge.poll(&mut self.tree, scale_factor)
    }

    /// Sincroniza el teclado virtual (IME) con el estado del árbol.
    ///
    /// # Mecanismo (poll en frame, no eventos)
    ///
    /// No hay un evento fiable de "el foco del árbol cambió": el foco lo
    /// mueven `input.rs` (clicks, Tab) y las propias apps, y el flag de IME lo
    /// marcan los controles de texto; unificar todas esas fuentes en un evento
    /// sería frágil. En su lugar, al inicio de cada frame se consultan los dos
    /// flags del árbol ([`WidgetTree::ime_active`] y
    /// [`WidgetTree::focused`]) y la decisión pura [`should_allow_ime`]:
    ///
    /// * `true` → se pide mostrar el teclado virtual (en Android/iOS).
    /// * `false` → se pide ocultarlo.
    ///
    /// **Sólo en transiciones o re-peticiones**: `ime_allowed_state` guarda lo
    /// último pedido y `ime_request_seen` el último
    /// [`WidgetTree::ime_request_serial`] consumido. Pedir el mismo estado en
    /// cada frame sería trabajo inútil y en Android podría forzar
    /// re-aperturas del teclado; por eso sólo se aplica cuando cambia el estado
    /// deseado o cuando un toque en el editor ya enfocado
    /// ([`WidgetTree::request_ime`]) avanza el serial con `allow == true`.
    /// Aun así el serial se consume SIEMPRE (también con `allow == false`),
    /// para que una petición vieja no reabra el teclado en un frame futuro.
    ///
    /// # Android: puente JNI vs. camino legacy
    ///
    /// Con un `AndroidImeBridge` instalado
    /// (`App::android_ime`) la autoridad de la sesión es el puente Java
    /// (`InputConnection`): NO se llama a `Window::set_ime_allowed` y la
    /// visibilidad se traduce con `ime_bridge_action` (mostrar/ocultar en
    /// transición; `refresh_session` cuando la sesión se cerró o hubo una
    /// re-petición, para reabrirla con un `Begin` nuevo). `ime_allowed_state`
    /// y `ime_request_seen` se conservan como ESPEJO de la política: el mismo
    /// gating de foco real de ventana y la misma deduplicación por frame. Sin
    /// puente (Activity sin `ImeNativeActivity` compatible) se mantiene el
    /// camino legacy de winit tal cual.
    ///
    /// # Obligación de petición y watchdog (solo Android)
    ///
    /// Tras cada petición REAL de visibilidad (winit legacy o puente JNI) se
    /// arma una OBLIGACIÓN de petición (`App::arm_ime_request`) con
    /// presupuesto acotado (`IME_PROBE_SAMPLES`): 200 ms para la primera
    /// muestra y 250 ms para las siguientes. Una apertura pasa al watchdog en
    /// cuanto lee IME > 0; un cierre se confirma con un 0 válido. El watchdog
    /// (250 ms, teclado visible) es una fase APARTE: consume una lectura de 0
    /// sin destruir la obligación de una petición pendiente.
    /// `Unavailable`/`Unknown` no son 0: la obligación reintenta de forma
    /// acotada y el watchdog se detiene. No hay `Poll` continuo.
    ///
    /// # Limitaciones (documentadas, QA en dispositivo)
    ///
    /// * La re-apertura por toque es *best effort*: el sistema puede decidir no
    ///   mostrar el teclado (p. ej. foco de ventana perdido); ninguna ruta lo
    ///   garantiza. El comportamiento real queda pendiente de QA en
    ///   dispositivo.
    /// * El cierre con el botón "atrás" de Android NO reabre el teclado: la
    ///   lectura de insets retira la intención y `ime_allowed_state` la sigue
    ///   (`publish_keyboard_reading`); reabrir exige un toque nuevo del editor.
    ///   Con API < 30 no hay visibilidad que leer: solo se publica
    ///   `keyboard_inset = 0`, y volver de segundo plano sí lo reabre.
    /// * Presupuesto de apertura ACOTADO: si ninguna de las
    ///   `IME_PROBE_SAMPLES` muestras (~950 ms) ve IME > 0, la obligación
    ///   caduca y no se reintenta sola (hará falta otro toque/evento). Un
    ///   canal `Unknown`/`Unavailable` consume presupuesto pero NO se
    ///   interpreta como cierre: el store conserva el teclado previo y el
    ///   watchdog se detiene si su lectura también es inválida.
    /// * Abrir exige foco REAL de ventana (`Window::has_focus`), no sólo el
    ///   foco del árbol: tras `Focused(false)` el poll no reabre aunque
    ///   `ime_active == focused` y `applied == false`. Al recuperar el foco de
    ///   ventana se conserva la política existente: si el editor sigue siendo
    ///   el dueño/foco del árbol, la transición `applied == false` vuelve a
    ///   pedir el teclado (petición REAL, que arma su obligación); los eventos
    ///   sólo mantienen el watchdog si el IME sigue visible.
    /// * Si aún no hay ventana (`self.window == None`) no se abre nada; en el
    ///   ciclo real [`Self::render_frame`] sólo corre con ventana creada.
    /// * En targets distintos de Android, `render_frame` actualiza el área del
    ///   caret del editor enfocado con coordenadas lógicas; en Android no se
    ///   compila porque winit 0.30 implementa `set_ime_cursor_area` como no-op.
    ///
    /// # Reset de la composición del SO
    ///
    /// Si el árbol canceló una composición por cambio de foco, destrucción,
    /// desconexión o deshabilitación del dueño, deja armado un reset one-shot
    /// ([`WidgetTree::take_ime_reset_request`]). Este poll lo retira del árbol
    /// y lo conserva como PENDIENTE si en este frame no se puede aplicar (IME
    /// no aplicado o ventana sin foco), junto con la identidad de la sesión
    /// que lo originó (editor enfocado, token de sesión de texto y serial IME).
    /// En un frame posterior, si el IME está aplicado y la ventana tiene foco,
    /// se aplica SOLO cuando esa identidad sigue siendo la misma: llama a
    /// `set_ime_allowed(false)` seguido de `set_ime_allowed(true)` en el MISMO
    /// frame, así el SO descarta la composición del editor anterior y un
    /// `Commit` tardío no puede llegar al editor nuevo. Si la identidad cambió
    /// (editor destruido, foco movido a otro editor, sesión refrescada o toque
    /// nuevo), el reset se descarta sin tocar la ventana y se desarma el
    /// descarte del primer `Commit` directo (`note_ime_reset_applied`), para no
    /// perder un commit legítimo de la sesión nueva. Perder el foco de ventana
    /// NO cancela la composición del árbol (ver `WindowEvent::Focused`).
    /// En Android se retira sin tocar la ventana: con puente las sesiones las
    /// gestiona el propio puente (y sin puente el camino legacy no requiere
    /// este reset). Limitación conocida: winit no identifica la sesión de
    /// origen de un evento IME de escritorio, así que la política es
    /// descartar por dueño en [`WidgetTree::dispatch_ime`] + reset del SO.
    fn sync_ime_state(&mut self) {
        // Antes de decidir: si el blur de un editor oculto enfoca otro visible,
        // el teclado pasa de uno a otro sin cerrarse.
        self.tree.release_hidden_focus();
        let allow = should_allow_ime(self.tree.ime_active(), self.tree.focused());
        let request = self.tree.ime_request_serial();
        // Misma fuente que `WindowEvent::Focused` (en Android, el `HAS_FOCUS`
        // de winit actualizado en `GainedFocus`/`LostFocus`; en macOS,
        // `isKeyWindow`). Sin ventana no hay foco real: no se abre IME.
        let window_focused = self
            .window
            .as_ref()
            .is_some_and(|window| window.has_focus());
        // Término de re-petición del plan: un toque en el editor ya enfocado
        // avanzó el serial. Con puente, además de re-pedir visibilidad se
        // refresca la sesión (el sistema pudo ocultar el teclado sin avisar).
        #[cfg(target_os = "android")]
        let request_is_new = allow && request != self.ime_request_seen;
        let plan = ime_sync_plan(
            allow,
            self.ime_allowed_state,
            request,
            self.ime_request_seen,
            window_focused,
        );
        if plan.apply {
            #[cfg(target_os = "android")]
            let applied_to_window = self.window.is_some();
            #[cfg(target_os = "android")]
            let applied_before = self.ime_allowed_state;
            #[cfg(target_os = "android")]
            if self.android_ime.is_some() {
                let session_open = self.tree.text_input_session().is_some();
                let action = ime_bridge_action(plan, allow, request_is_new, session_open);
                if let Some(bridge) = self.android_ime.as_mut() {
                    match action {
                        ImeBridgeAction::None => {}
                        ImeBridgeAction::SetVisible { visible, refresh } => {
                            // La INTENCIÓN va primero: si `refresh_session`
                            // abre una sesión nueva, su `Begin` ya lleva el
                            // `show` (una sola llamada a `showTextInput`).
                            bridge.set_visible(visible);
                            if refresh {
                                bridge.refresh_session(&mut self.tree);
                            }
                        }
                    }
                }
            } else if let Some(window) = &self.window {
                // Camino legacy (sin puente): winit mapea la petición al
                // teclado virtual de la plataforma.
                window.set_ime_allowed(allow);
            }
            #[cfg(not(target_os = "android"))]
            if let Some(window) = &self.window {
                // En desktop esto sólo alterna el soporte de IME (no hay
                // teclado virtual que mostrar); es inocuo y mantiene paridad
                // de código.
                window.set_ime_allowed(allow);
            }
            self.ime_allowed_state = allow;
            // Android: el backend aplica la orden de forma asíncrona; un
            // deadline de 200 ms confirma si el inset publica después. Con el
            // teclado ya visible, el watchdog de `about_to_wait` toma el
            // relevo cada `IME_WATCHDOG_INTERVAL`.
            #[cfg(target_os = "android")]
            if applied_to_window {
                self.arm_ime_request(allow, applied_before);
            }
        }
        // Cambio de editor con el teclado pedido: `allow` no cambia, pero el
        // puente publicó un `show` real. Se comprueba igual que las demás
        // peticiones.
        #[cfg(target_os = "android")]
        if self
            .android_ime
            .as_mut()
            .is_some_and(crate::android_ime::AndroidImeBridge::take_show_published)
            && !plan.apply
            && window_focused
        {
            self.ime_probes
                .arm_request(ImeProbeKind::Opening, Instant::now());
        }
        // Consumir SIEMPRE la petición observada: con `allow == false` no se
        // aplica nada, pero tampoco debe quedar pendiente para un frame
        // futuro.
        self.ime_request_seen = plan.seen;
        // Reset one-shot de la composición del SO (ver doc del método). Se
        // retira del árbol y, si no se puede aplicar todavía, se conserva con
        // la identidad de la sesión que lo originó. En Android con puente la
        // sesión la gestiona el puente: solo se retira.
        #[cfg(target_os = "android")]
        {
            let _ = self.tree.take_ime_reset_request();
        }
        #[cfg(not(target_os = "android"))]
        {
            let current = ImeResetOrigin {
                focused: self.tree.focused(),
                session: self.tree.text_input_session(),
                request: self.tree.ime_request_serial(),
            };
            // Un reset nuevo reemplaza al pendiente: el descarte del primer
            // `Commit` (`ime_stale_commit`) pertenece al más reciente.
            if self.tree.take_ime_reset_request() {
                self.ime_reset_pending = Some(current);
            }
            if let Some(origin) = self.ime_reset_pending {
                match ime_reset_action(origin, current, self.ime_allowed_state, window_focused) {
                    ImeResetAction::Apply => {
                        if let Some(window) = &self.window {
                            // Mismo frame: el SO descarta la composición del
                            // editor anterior (desktop no identifica la sesión
                            // de origen del evento).
                            window.set_ime_allowed(false);
                            window.set_ime_allowed(true);
                            // El primer `Commit` directo de la sesión nueva ya
                            // no puede ser un remanente.
                            self.tree.note_ime_reset_applied();
                            self.ime_reset_pending = None;
                        }
                    }
                    ImeResetAction::Discard => {
                        // El reset era de una sesión anterior: no debe afectar
                        // a la nueva, y su descarte de commit ya no aplica.
                        self.tree.note_ime_reset_applied();
                        self.ime_reset_pending = None;
                    }
                    ImeResetAction::Hold => {}
                }
            }
        }
    }

    /// Sincroniza la posición de la ventana de candidatos del IME desde el
    /// nodo caret registrado por el editor enfocado. Se ejecuta al final del
    /// frame, cuando layout y hooks ya asentaron (incluido el scroll de todos
    /// los ancestros), y la igualdad exacta evita repetir llamadas a winit.
    #[cfg(not(target_os = "android"))]
    fn sync_ime_cursor_area(&mut self, viewport: Size<f32>) {
        if self.tree.needs_layout(viewport) {
            // Un hook/handler aún dejó layout pendiente: la siguiente pasada
            // asentará la geometría antes de publicar el área.
            return;
        }
        let next = self
            .tree
            .focused()
            .and_then(|focused| self.tree.ime_caret_rect(focused))
            .and_then(ImeCursorArea::from_rect);
        let Some(window) = self.window.as_ref() else {
            self.ime_cursor_area = None;
            return;
        };
        if let Some(area) = take_changed_ime_cursor_area(&mut self.ime_cursor_area, next) {
            window.set_ime_cursor_area(
                LogicalPosition::new(area.position[0], area.position[1]),
                LogicalSize::new(area.size[0], area.size[1]),
            );
        }
    }

    /// Atiende un [`ImeEvent`] neutralizado (traducido de `WindowEvent::Ime`).
    ///
    /// * `Disabled` consume el serial de petición pendiente y **no** cambia
    ///   `ime_allowed_state` (reabrir exige un toque nuevo).
    /// * **Modo manual** ([`Self::on_ime`] `== Some`): solo se invoca el
    ///   handler; el motor **no** llama a [`WidgetTree::dispatch_ime`] (evita
    ///   aplicar el commit dos veces).
    /// * **Automático** (`on_ime == None`, recomendado): el árbol enruta al
    ///   editor enfocado con receptor y descarta commits tardíos. Pide frame
    ///   si entregó el evento o si es `Commit`/`Preedit` (puede cambiar
    ///   texto/visuales, mismo criterio que el modo manual).
    /// * **Puente Android**: con [`Self::android_ime`] activo, `Preedit` y
    ///   `Commit` NO se despachan al árbol en modo automático: el puente es la
    ///   autoridad de la sesión (`poll_android_ime`) y reenviarlos los
    ///   aplicaría dos veces. `Enabled`/`Disabled` conservan el ruteo normal.
    ///   En desktop (`has_android_bridge == false`) siempre se despacha.
    ///
    /// Es un método de `App` sin ventana ni plataforma: los tests de host
    /// cubren ambos modos directamente.
    fn handle_ime_event(&mut self, event: &ImeEvent) {
        // `Disabled` cancela la petición pendiente consumiendo el serial y NO
        // pone `ime_allowed_state` a `false` (eso crearía una transición que
        // reabriría el teclado en el siguiente frame). Sólo un toque nuevo
        // (serial distinto) vuelve a pedir `true`. En la configuración Android
        // observada (NativeActivity sin glue Java, winit 0.30.13) este evento
        // no llega: el cierre por "atrás" lo detectan las lecturas de insets
        // (`publish_keyboard_reading`), sin tocar el serial.
        if matches!(event, ImeEvent::Disabled) {
            self.ime_request_seen = self.tree.ime_request_serial();
        }
        if let Some(handler) = self.on_ime.as_mut() {
            handler(&mut self.tree, event);
            // El commit puede insertar texto: pedir frame para reflejarlo. El
            // preedit puro v1 no cambia píxeles, pero un repaint de más es
            // inocuo (evento infrecuente).
            self.mark_dirty();
            return;
        }
        #[cfg(target_os = "android")]
        let has_android_bridge = self.android_ime.is_some();
        #[cfg(not(target_os = "android"))]
        let has_android_bridge = false;
        let dispatched = Self::ime_auto_dispatch_allowed(has_android_bridge, event);
        let delivered = dispatched && self.tree.dispatch_ime(event);
        // Un `Commit`/`Preedit` puede cambiar texto o visuales aunque el
        // receptor no lo declare entregado; un evento infrecuente justifica el
        // repaint (mismo criterio que el modo manual histórico). Con puente
        // Android no se despachó: el puente ya pidió su frame vía
        // `poll_android_ime`.
        if dispatched
            && (delivered || matches!(event, ImeEvent::Commit(_) | ImeEvent::Preedit { .. }))
        {
            self.mark_dirty();
        }
    }

    /// Decisión PURA del modo automático: ¿hay que pasar `event` a
    /// [`WidgetTree::dispatch_ime`]?
    ///
    /// Con puente Android activo, `Preedit`/`Commit` los aplica el puente
    /// ([`Self::poll_android_ime`]) y el árbol no debe reaplicarlos. El resto
    /// de eventos conserva el ruteo de escritorio.
    fn ime_auto_dispatch_allowed(has_android_bridge: bool, event: &ImeEvent) -> bool {
        !(has_android_bridge && matches!(event, ImeEvent::Preedit { .. } | ImeEvent::Commit(_)))
    }

    /// Android (F14b + teclado): lee los insets del sistema y, si se
    /// obtienen, guarda los DOS canales: la safe area en el store (px físicos
    /// → lógicos con el scale factor de la ventana) y la altura del teclado
    /// virtual (IME) en su canal INDEPENDIENTE
    /// ([`SafeAreaStore::set_keyboard_logical`], ya convertida a px lógicos
    /// con [`crate::safe_area::scale_physical_inset`]). Marca `dirty` SOLO si
    /// la lectura válida cambió safe area o teclado.
    ///
    /// Devuelve `None` si no hay reader o la lectura JNI completa falló. Un
    /// fallo SÓLO del canal del IME NO es un error total: el reader devuelve
    /// `Some(reading)` con `ime_bottom = None`, la safe area se actualiza y el
    /// teclado conserva su valor previo; el scheduler recibe esa validez como
    /// `ImeChannel::Unknown` (nunca como cero). `Some(0)` sí es una lectura
    /// real de teclado cerrado y limpia el canal.
    ///
    /// Se invoca cuando la ventana (y su vista) ya existen: `Resized`,
    /// `Resumed` (primera lectura), `Focused(true)`, `ScaleFactorChanged`, el
    /// helper común `poll_and_watch_ime` y cada vencimiento de las fases del
    /// IME tras `set_ime_allowed`. La primera lectura es la que adjunta el
    /// hilo a la JVM (ver [`crate::android_insets::InsetsReader::read`]); en
    /// error de JNI se deja el store como está (ceros hasta que tenga éxito) y
    /// no se marca `dirty`.
    #[cfg(target_os = "android")]
    fn poll_ime_insets(&mut self, scale_factor: f32) -> Option<ImePollOutcome> {
        let outcome = self.ingest_safe_area_insets(scale_factor)?;
        // Repintar SOLO si la lectura válida cambió algún canal. Los eventos
        // que llaman aquí ya marcan `dirty` para el primer frame; una lectura
        // idéntica en un reintento no debe forzar frames extra.
        if outcome.changed {
            self.mark_dirty();
        }
        Some(outcome)
    }

    /// Arma el watchdog si una lectura VÁLIDA publica el IME visible.
    ///
    /// Helper común para no depender de un evento concreto: lo usan
    /// `Resized`, `ScaleFactorChanged`, `Focused(true)`, `Resumed` y la
    /// ingesta de `sync_android_root_insets`. `ensure` no crea obligaciones de
    /// petición ni reinicia su presupuesto.
    #[cfg(target_os = "android")]
    fn watch_visible_ime(&mut self, outcome: ImePollOutcome, window_focused: bool) {
        if outcome.ime.known_px().is_some_and(|px| px > 0) {
            self.ensure_ime_probes(Instant::now(), window_focused);
        }
    }

    /// Relee insets y mantiene la vigilancia si la lectura válida ve el IME.
    #[cfg(target_os = "android")]
    fn poll_and_watch_ime(&mut self, scale_factor: f32, window_focused: bool) {
        if let Some(outcome) = self.poll_ime_insets(scale_factor) {
            self.publish_keyboard_visible(window_focused);
            self.watch_visible_ime(outcome, window_focused);
        }
    }

    /// Lleva al árbol la visibilidad de la última lectura (no la altura: esa la
    /// sincroniza cada frame `sync_android_ime_avoidance`). Si el usuario cerró el
    /// teclado, ni `resumed` ni una sesión nueva lo vuelven a pedir.
    #[cfg(target_os = "android")]
    fn publish_keyboard_visible(&mut self, window_focused: bool) {
        let visible = self
            .insets_reader
            .as_ref()
            .and_then(crate::android_insets::InsetsReader::ime_visible);
        let applied = self.ime_allowed_state;
        if publish_keyboard_reading(
            &mut self.tree,
            &mut self.ime_allowed_state,
            visible,
            window_focused,
        ) {
            self.mark_dirty();
        }
        if applied != self.ime_allowed_state
            && let Some(bridge) = self.android_ime.as_mut()
        {
            bridge.follow_visible(self.ime_allowed_state);
        }
    }

    /// Android despachó insets: una lectura del estado vigente.
    ///
    /// El aviso demuestra que la vista del motor recibe los despachos, así que
    /// el vigilante periódico se retira. Sin edge-to-edge (`Failed`) el sistema
    /// puede consumir los insets antes de llegar a la vista: se conserva.
    #[cfg(target_os = "android")]
    fn on_android_insets_changed(&mut self) {
        self.insets_signal.begin_read();
        if self.stopped() {
            return;
        }
        let ready = self.android_setup_state.as_ref().is_some_and(|state| {
            AndroidSetupState::from_atomic(state.load(Ordering::Acquire))
                == AndroidSetupState::Ready
        });
        self.ime_probes.set_events(ready);
        let Some((scale, focused)) = self
            .window
            .as_ref()
            .map(|window| (window.scale_factor() as f32, window.has_focus()))
        else {
            return; // `Resumed` lee al crear la ventana.
        };
        self.poll_and_watch_ime(scale, focused);
    }

    /// Lee los insets y actualiza el store SIN tocar `dirty`.
    ///
    /// La safe area se publica SIEMPRE que la lectura exista. El teclado SÓLO
    /// se actualiza si `reading.ime_bottom` es `Some(px)`: `Some(0)` es una
    /// lectura real de teclado cerrado y limpia el canal; `None` significa que
    /// el canal IME no se pudo leer (JNI/null) y **conserva el valor previo
    /// del store** (no se convierte en cero).
    ///
    /// Devuelve `Some(outcome)` si la lectura JNI tuvo éxito (`changed` indica
    /// que safe area o teclado cambiaron, e `ime` la validez/valor del canal)
    /// y `None` si no hay reader o la lectura falló. Lo usan
    /// [`Self::sync_android_root_insets`] (para converger sin bucle y decidir
    /// si arma la vigilancia con una lectura VÁLIDA de IME visible) y
    /// [`Self::poll_ime_insets`] (que añade el `dirty`).
    #[cfg(target_os = "android")]
    fn ingest_safe_area_insets(&mut self, scale_factor: f32) -> Option<ImePollOutcome> {
        let reading = self.insets_reader.as_ref()?.read()?;
        let ime = ime_channel(reading.ime_bottom);
        let changed = ingest_insets_reading(&self.safe_area, reading, scale_factor);
        Some(ImePollOutcome { changed, ime })
    }

    /// Sincroniza los insets de contenido de la raíz con la política Android
    /// y el estado del setup edge-to-edge.
    ///
    /// Se llama al inicio de cada frame, ANTES de `needs_layout`, para que el
    /// layout de este frame ya vea el padding efectivo. Reglas:
    ///
    /// * Setup `Pending` → no se toca el árbol; se pide un redraw acotado
    ///   ([`ANDROID_INSETS_PROBE_BUDGET`]) hasta que el callback publique
    ///   `Ready`/`Failed` (el evento de usuario también despierta el loop). Al
    ///   agotarse el presupuesto se reclama `Failed` de forma atómica y se
    ///   emite un diagnóstico ÚNICO; un callback tardío no puede pisarlo.
    /// * Setup `Failed` → insets de raíz a CERO: sin edge-to-edge fiable no
    ///   se añaden márgenes de motor (evita la doble reserva; el sistema
    ///   gestiona las barras).
    /// * Setup `Ready` + `SafeArea` → insets lógicos del store (barras +
    ///   cutout; el IME NO entra). Mientras no se haya visto un valor
    ///   distinto de cero se relee el store en cada frame y se pide redraw,
    ///   con presupuesto: un cero transitorio no se convierte en promesa.
    ///   Los primeros frames pueden alcanzar a pintarse sin margen mientras
    ///   converge; el motor no bloquea el hilo UI para esperar al sistema.
    /// * Setup `Ready` + `EdgeToEdge` → cero (contenido detrás de las
    ///   barras); la app decide si usa `FrameInfo::safe_area` a mano.
    ///
    /// `WidgetTree::set_root_insets` es idempotente por igualdad: en estado
    /// estable esta llamada no sube revisiones ni invalida caches.
    #[cfg(target_os = "android")]
    fn sync_android_root_insets(&mut self) {
        // Este canal informativo también lo consumen overlays de `ui` aunque
        // la app no haya registrado `on_frame`; mantenerlo al día en el
        // camino común de layout, no solo dentro del callback opcional.
        self.tree.set_root_system_insets(self.safe_area.logical());
        let Some(state) = self.android_setup_state.clone() else {
            return; // App sin setup (tests/clásico): no se inventan insets.
        };
        let mut setup = AndroidSetupState::from_atomic(state.load(Ordering::Acquire));

        if setup == AndroidSetupState::Pending
            && self.android_window_policy == AndroidWindowPolicy::SafeArea
        {
            match android_pending_action(self.android_insets_probe) {
                AndroidPendingAction::ProbeAgain => {
                    // Aún no se sabe si el sistema sigue reservando: no se
                    // tocan los márgenes. Un redraw acotado mantiene la
                    // convergencia sin bloquear el hilo UI ni girar para
                    // siempre.
                    self.android_insets_probe -= 1;
                    self.mark_dirty();
                    return;
                }
                AndroidPendingAction::ClaimFailure => {
                    // Presupuesto agotado: se reclama el fallo de forma
                    // ATÓMICA (`Pending → Failed`). Un callback tardío sólo
                    // puede hacer `Pending → Ready/Failed`, así que no puede
                    // resucitar un setup ya degradado (ni al revés). Si el
                    // callback ganó la carrera, se relee su estado y se sigue
                    // con él.
                    match state.compare_exchange(
                        ANDROID_SETUP_PENDING,
                        ANDROID_SETUP_FAILED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => {
                            eprintln!(
                                "[engine/android] setup edge-to-edge sin confirmar tras {} \
                                 frames; se degrada a cero márgenes de raíz",
                                ANDROID_INSETS_PROBE_BUDGET
                            );
                            setup = AndroidSetupState::Failed;
                        }
                        Err(actual) => setup = AndroidSetupState::from_atomic(actual),
                    }
                }
            }
        }

        if setup == AndroidSetupState::Ready
            && !self.android_insets_settled
            && self.android_window_policy == AndroidWindowPolicy::SafeArea
        {
            if let Some(scale) = self
                .window
                .as_ref()
                .map(|window| window.scale_factor() as f32)
                && let Some(observed) = self.ingest_safe_area_insets(scale)
            {
                // Sólo una lectura VÁLIDA de IME visible arma la vigilancia; un
                // canal inválido no rearma desde el store previo.
                let focused = self
                    .window
                    .as_ref()
                    .is_some_and(|window| window.has_focus());
                self.publish_keyboard_visible(focused);
                self.watch_visible_ime(observed, focused);
            }
            let logical = self.safe_area.logical();
            if logical.iter().any(|inset| *inset > 0.0) {
                self.android_insets_settled = true;
            } else if self.android_insets_probe > 0 {
                // Cero diagnóstico: seguir leyendo en los próximos redraws.
                self.android_insets_probe -= 1;
                self.mark_dirty();
            } else {
                // Presupuesto agotado: se acepta el cero (p. ej. sin barras).
                self.android_insets_settled = true;
            }
        }

        let Some(insets) =
            android_root_insets_for(self.android_window_policy, setup, self.safe_area.logical())
        else {
            return;
        };
        self.tree.set_root_insets(insets);
    }

    /// Android: aplica el contraste pedido para los íconos de las barras del
    /// sistema cuando cambia respecto del último job programado.
    ///
    /// La app puede forzarlo con [`crate::set_system_bar_style`] o dejarlo en
    /// `Auto` en la configuración del motor (independientemente de
    /// [`AndroidWindowPolicy`]); `Auto` se resuelve con la luminancia del
    /// `clear_color`. El job JNI corre en el
    /// hilo Java de la UI (`run_on_java_main_thread`); aquí solo se publica el
    /// estilo y se evita repetir el trabajo en frames sin cambio. Un fallo del
    /// job se registra dentro de `apply_system_bar_style` y no afecta al frame.
    #[cfg(target_os = "android")]
    fn sync_android_system_bar_style(&mut self) {
        let Some(app) = self.android_app.clone() else {
            return; // App sin AndroidApp (tests/clásico): nada que aplicar.
        };
        let style = crate::system_bar::resolve(
            crate::system_bar::requested(self.config.system_bar_style),
            self.config.clear_color,
        );
        if self.last_system_bar_style == Some(style) {
            return;
        }
        // El receptor (`runner_app`) y la app capturada por el closure son
        // clones DISTINTOS: mezclarlos daría E0505 (mismo patrón que el setup
        // edge-to-edge).
        let runner_app = app.clone();
        let callback_app = app;
        let sdk_version = self.android_sdk_version;
        runner_app.run_on_java_main_thread(Box::new(move || {
            let _ = crate::android_insets::apply_system_bar_style(
                callback_app.vm_as_ptr(),
                callback_app.activity_as_ptr(),
                sdk_version,
                style,
            );
        }));
        self.last_system_bar_style = Some(style);
    }

    /// Android: publica el alto lógico del teclado virtual en la evitación
    /// AUTOMÁTICA del árbol.
    ///
    /// Se llama al inicio de cada frame, después de
    /// [`Self::sync_android_root_insets`] y antes de `needs_layout`, para que
    /// el padding efectivo de la raíz y el one-shot de revelado de este frame
    /// vean el IME vigente. El árbol combina este valor con la safe area por
    /// `max` (nunca suma) y no muta `FrameInfo::viewport`,
    /// [`WidgetTree::root_content_insets`] ni el `SafeAreaStore`.
    ///
    /// `set_ime_auto_avoidance(false)` (p. ej. `ui::ime::KeyboardAvoidance`)
    /// convierte esta llamada en un no-op: el consumidor que reserva espacio
    /// conserva el control.
    #[cfg(target_os = "android")]
    fn sync_android_ime_avoidance(&mut self) {
        let keyboard = self.safe_area.keyboard_inset();
        self.tree.set_ime_keyboard_inset(keyboard);
    }

    /// Atiende un evento del adaptador AccessKit (macOS).
    ///
    /// # V1
    ///
    /// * `InitialTreeRequested` → sirve el árbol completo actual
    ///   ([`crate::a11y_macos::serve_initial_tree`]) con el store del
    ///   [`SemanticsHandle`](crate::semantics::SemanticsHandle) compartido, si
    ///   se instaló por [`RuntimeOptions::with_semantics`]. Si no hay handle se
    ///   sirve un store vacío: `project_semantics` emite entonces un árbol
    ///   válido con solo el nodo raíz (mejor que dejar a VoiceOver con el
    ///   placeholder del adaptador), y se loguea el wiring pendiente.
    /// * `ActionRequested` → se enruta mediante el mapeo estable
    ///   `NodeId → WidgetId` del [`crate::semantics::SemanticStore`]; los
    ///   dispatchers del árbol resuelven las acciones compatibles.
    /// * `AccessibilityDeactivated` → se deja de enviar deltas hasta que el
    ///   adaptador vuelva a pedir el árbol completo.
    ///
    /// No marca `dirty`: la accesibilidad no cambia píxeles; el árbol que se
    /// proyecta es el del estado actual del motor.
    #[cfg(any(windows, target_os = "macos"))]
    fn handle_a11y_event(&mut self, event: accesskit_winit::Event) {
        // Ventana única, pero defensivo: ignora eventos de otra ventana.
        if self
            .window
            .as_ref()
            .is_some_and(|window| window.id() != event.window_id)
        {
            return;
        }

        let kind = &event.window_event;
        if crate::a11y_macos::is_initial_tree_request(kind) {
            // Sincronización previa a la proyección (contrato 2D §4.5): el
            // store instalado poda las eliminaciones aunque no haya habido un
            // frame entre medias. Un store prestado se omite (sin panic).
            if let Some(handle) = self.semantics_handle.as_ref() {
                let _ = handle.try_sync_removals(&self.tree);
            }
            // Préstamos disjuntos: `tree`/handle (inmutable) y `adapter` (mut)
            // son campos distintos de `App`. El handle comparte el MISMO store
            // que la app: no se clona ni se reinstala nada.
            let tree = &self.tree;
            let Some(adapter) = self.a11y.as_mut() else {
                return;
            };
            let scale_factor = self
                .window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor());
            match self.semantics_handle.as_ref() {
                Some(handle) => {
                    crate::a11y_macos::sync_initial_snapshot(handle, tree);
                    handle.with_store(|store| {
                        crate::a11y_macos::serve_initial_tree(adapter, tree, store, scale_factor);
                    });
                }
                None => {
                    // Fallback sin handle: raíz sintética y log del wiring
                    // pendiente. Se crea vacío (sin asignación) para que la
                    // petición de VoiceOver nunca quede sin respuesta.
                    eprintln!(
                        "[engine/a11y] InitialTreeRequested sin SemanticsHandle: \
                         se sirve el árbol raíz (usa RuntimeOptions::with_semantics \
                         para publicar widgets)"
                    );
                    let fallback_store = crate::semantics::SemanticStore::new();
                    crate::a11y_macos::serve_initial_tree(
                        adapter,
                        tree,
                        &fallback_store,
                        scale_factor,
                    );
                }
            }
            self.a11y_initialized = true;
            return;
        }

        if matches!(kind, accesskit_winit::WindowEvent::AccessibilityDeactivated) {
            self.a11y_initialized = false;
        }
        if let accesskit_winit::WindowEvent::ActionRequested(action) = kind {
            let routed = if action.target_tree == accesskit::TreeId::ROOT {
                self.semantics_handle.as_ref().is_some_and(|handle| {
                    handle.with_store(|store| {
                        store.route_action(&mut self.tree, action.target_node, action.action)
                    })
                })
            } else {
                false
            };
            if routed {
                self.mark_dirty();
            } else {
                eprintln!("[engine/a11y] ActionRequested sin ruta nativa disponible: {action:?}");
            }
        }
        // La próxima activación volverá a servir el árbol completo.
    }

    /// Poll del long press táctil (S0): si su deadline venció, despacha
    /// `LongPressPhase::Started` (UNA vez) y marca `dirty` solo si el handler
    /// pudo cambiar algo. Sin deadline pendiente es no-op: el loop sigue en
    /// `Wait`/`WaitUntil` y no se repinta por tick.
    fn poll_long_press(&mut self, now: Instant) {
        if self.input.next_touch_long_press_deadline().is_none() {
            return;
        }
        let outcome = self.input.poll_touch_long_press(&mut self.tree, now);
        if outcome.repaint {
            self.mark_dirty();
        }
    }

    /// Poll del fling táctil: integra un tick si su deadline venció y pide
    /// frame SOLO cuando el offset cambió de verdad. Sin deadline es no-op
    /// (el loop sigue en `Wait`/`WaitUntil`, sin wake al terminar).
    fn poll_scroll_fling(&mut self, now: Instant) {
        if self.input.next_scroll_fling_deadline().is_none() {
            return;
        }
        let outcome = self.input.poll_scroll_fling(&mut self.tree, now);
        if outcome.repaint {
            self.mark_dirty();
        }
    }

    /// Publica en el backend JNI del clipboard Android el foreground que
    /// corresponde al evento de ciclo de vida.
    ///
    /// Sin instalación `set_foreground` es un no-op. Sólo existe en Android:
    /// desktop no tiene backend de clipboard JNI y su comportamiento no
    /// cambia.
    #[cfg(target_os = "android")]
    fn apply_clipboard_lifecycle(&self, event: ClipboardForegroundEvent) {
        if let Some(foreground) = clipboard_foreground_for(event) {
            crate::android_clipboard::set_foreground(foreground);
        }
    }

    /// Instala el transporte JNI del menú nativo de selección y su presenter
    /// W1 (Android).
    ///
    /// Se llama UNA vez desde [`run_android_with_options`], cuando la `App`
    /// (árbol), el proxy del loop y la `AndroidApp` están disponibles. Si la
    /// Activity no expone `ActionModeNativeActivity`, `install` devuelve
    /// `None` y no se toca nada: el menú custom sigue siendo el camino.
    /// Idempotente: con una instalación viva no hace nada.
    #[cfg(target_os = "android")]
    fn install_android_action_mode(
        &mut self,
        app: winit::platform::android::activity::AndroidApp,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        if self.android_action_mode.is_some() || self.android_action_mode_presenter.is_some() {
            return;
        }
        let Some(mut guard) =
            crate::android_action_mode::AndroidActionModeGuard::install(app, wake)
        else {
            return;
        };
        let Some(presenter) = guard.presenter() else {
            guard.destroy();
            return;
        };
        match crate::text_selection::install_selection_menu_presenter(&mut self.tree, presenter) {
            Some(id) => {
                self.android_action_mode_presenter = Some(id);
                self.android_action_mode = Some(guard);
            }
            None => guard.destroy(),
        }
    }

    /// Cancela la sesión nativa de selección (si la hay) y cierra el gate de
    /// primer plano del transporte Android.
    ///
    /// Se usa en `suspended`: la sesión Java no sobrevive al background. W1
    /// programa `hide` a través del presenter y limpia menú/tiradores/watcher
    /// con guards de liveness. `Focused(false)` NO llama a esto: la pérdida de
    /// foco puede ser transitoria. No destruye el transporte; `resumed` lo
    /// reabre.
    #[cfg(target_os = "android")]
    fn cancel_android_action_mode(&mut self) {
        let _ = crate::text_selection::cancel_active_selection_route(&mut self.tree);
        if let Some(guard) = self.android_action_mode.as_mut() {
            guard.set_foreground(false);
        }
    }

    /// ¿Este evento termina una pulsación de Back? Lleva la cuenta de las
    /// que están en curso: debe ver todos los eventos de la ventana.
    #[cfg(target_os = "android")]
    fn completes_back_press(&mut self, event: &WindowEvent) -> bool {
        use crate::android_back::BackKey;
        use winit::platform::android::KeyEventExtAndroid as _;
        match event {
            WindowEvent::Focused(false) => {
                self.back_presses.cancel_all();
                false
            }
            WindowEvent::KeyboardInput {
                device_id,
                event,
                is_synthetic: false,
            } if crate::android_back::is_back_key(&event.logical_key) => {
                let key = match event.state {
                    ElementState::Pressed => BackKey::Down {
                        repeat: event.repeat,
                    },
                    ElementState::Released => BackKey::Up {
                        cancelled: event.is_cancelled(),
                    },
                };
                self.back_presses.key(*device_id, key)
            }
            _ => false,
        }
    }

    /// Atiende el botón Back de Android (R03-B7) cuando nadie lo consumió antes
    /// en la pila nativa.
    ///
    /// Orden de consumo (ver [`crate::android_back::back_action`]):
    ///
    /// 1. **IME/editor**: se apaga la petición de teclado y se retira el foco
    ///    (`set_focus(None)` cierra la sesión de texto y dispara los `blur`
    ///    existentes). El `sync_ime_state` del siguiente frame aplica
    ///    `set_visible(false)` al puente o `set_ime_allowed(false)` al camino
    ///    legacy. No se cierra la Activity.
    /// 2. **Menú de selección/action mode activo**: se cancela la ruta W1
    ///    (oculta el `ActionMode`/tiradores). No se cierra la Activity.
    /// 3. **Handler de app**: se invoca la pila del `WidgetTree` en orden LIFO.
    /// 4. **Nadie consume**: se pide `Activity.finish()` por JNI y el loop
    ///    sigue vivo hasta `Destroy` ([`App::request_android_close`]). Si
    ///    `finish` falla, la app sigue funcionando y otro Back lo reintenta.
    #[cfg(target_os = "android")]
    fn handle_android_back(&mut self, event_loop: &ActiveEventLoop) {
        use crate::android_back::{BackAction, BackConsumer, BackState};
        self.tree.note_user_interaction();
        let state = BackState {
            ime_or_editor: self.tree.ime_active().is_some()
                || self.tree.text_input_session().is_some(),
            selection_menu: crate::text_selection::selection_route_active(&self.tree)
                || crate::text_selection::selection_gesture_pending(&self.tree),
            handler_consumes: false,
        };
        let action = crate::android_back::back_action_with_handler(state, || {
            self.tree.try_invoke_back_handlers()
        });
        match action {
            BackAction::Consumed(BackConsumer::ImeOrEditor) => {
                if let Some(id) = self.tree.ime_active() {
                    self.tree.set_ime_active(id, false);
                }
                self.tree.set_focus(None);
                self.mark_dirty();
            }
            BackAction::Consumed(BackConsumer::SelectionMenu) => {
                if crate::text_selection::cancel_active_selection_route(&mut self.tree) {
                    self.mark_dirty();
                }
            }
            BackAction::Consumed(BackConsumer::AppHandler) => {}
            BackAction::Finish => {
                eprintln!("[R03-B7-LIFECYCLE] back -> finish");
                self.close(event_loop);
            }
        }
    }

    /// Teardown explícito e idempotente del menú nativo Android.
    ///
    /// Orden: cancelar la sesión/ruta W1, retirar SOLO el presenter propio
    /// (`hide` best-effort) y destruir el transporte (`hide` + `enable(0)`).
    /// Los `take()` hacen que `exiting` y `Drop` no repitan trabajo.
    #[cfg(target_os = "android")]
    fn teardown_android_action_mode(&mut self) {
        let _ = crate::text_selection::cancel_active_selection_route(&mut self.tree);
        if let Some(id) = self.android_action_mode_presenter.take() {
            let _ = crate::text_selection::remove_selection_menu_presenter(&mut self.tree, id);
        }
        if let Some(mut guard) = self.android_action_mode.take() {
            guard.destroy();
        }
    }

    /// Instala (UNA vez) el presenter nativo `NSMenu` de macOS y su handle de
    /// wake.
    ///
    /// Solo se llama desde [`ApplicationHandler::resumed`], cuando la ventana
    /// real ya existe y el proxy fue reservado por [`run`]. `resumed` no puede
    /// crear proxies; por eso el proxy vive en [`App::mac_selection_menu_proxy`].
    /// Es idempotente: con handle/presenter vivos no hace nada. Si AppKit no
    /// expone un `NSView` válido (o no estamos en el hilo principal), no se
    /// instala y W1 conserva el menú engine.
    #[cfg(target_os = "macos")]
    fn install_mac_selection_menu(&mut self, window: &Arc<Window>) {
        if self.mac_selection_menu.is_some() || self.mac_selection_menu_presenter.is_some() {
            return;
        }
        let Some(proxy) = self.mac_selection_menu_proxy.clone() else {
            return;
        };
        let Some((presenter, handle)) =
            crate::macos_selection_menu::MacSelectionMenuPresenter::new(Arc::clone(window), proxy)
        else {
            return;
        };
        // Si W1 rechaza la instalación (reentrancia u otro árbol dueño), el
        // presenter/handle se sueltan; su `Drop` cancela un popup residual.
        if let Some(id) = crate::text_selection::install_selection_menu_presenter(
            &mut self.tree,
            Box::new(presenter),
        ) {
            self.mac_selection_menu_presenter = Some(id);
            self.mac_selection_menu = Some(handle);
        }
    }

    /// Cancela la sesión nativa de selección macOS (hide/cancelTracking) sin
    /// retirar el presenter instalado.
    ///
    /// Se usa en `Focused(false)`: perder el foco es temporal y el presenter
    /// puede reutilizarse en el siguiente gesto. Devuelve `true` si había una
    /// ruta activa que limpiar (para pedir repintado).
    #[cfg(target_os = "macos")]
    fn cancel_mac_selection_menu(&mut self) -> bool {
        crate::text_selection::cancel_active_selection_route(&mut self.tree)
    }

    /// Retira el presenter macOS del thread-local W1 y suelta el handle.
    ///
    /// NO limpia `mac_selection_menu_proxy`: se conserva para una posible
    /// reinstalación tras `WindowEvent::Destroyed`. Idempotente.
    #[cfg(target_os = "macos")]
    fn remove_mac_selection_menu(&mut self) {
        let _ = crate::text_selection::cancel_active_selection_route(&mut self.tree);
        if let Some(id) = self.mac_selection_menu_presenter.take() {
            let _ = crate::text_selection::remove_selection_menu_presenter(&mut self.tree, id);
        }
        self.mac_selection_menu = None;
    }

    /// Guarda el estado persistido en una transición de ciclo de vida.
    ///
    /// Drena con `drain_ui` (y no con `drain`) para aplicar también los
    /// bindings: con la cola ya vacía, ningún frame posterior los aplicaría.
    fn persist_for_lifecycle(&mut self, transition: &str) {
        let Self { state, tree, .. } = self;
        let report = crate::state::persistence::flush_for_lifecycle(
            || state.has_pending(),
            || crate::state::binding::drain_ui(state, tree),
        );
        if !report.is_completed() {
            eprintln!("[persistence] {transition}: guardado incompleto: {report:?}");
        }
    }

    /// Guarda lo que haya confirmado el desmontaje posterior al primer
    /// guardado. Sin cambios nuevos no hace nada: no repite los fallidos.
    fn persist_teardown_changes(&mut self, transition: &str) {
        if self.state.has_pending() || crate::state::persistence::flush_status().pending > 0 {
            self.persist_for_lifecycle(transition);
        }
    }

    /// Desmonta la interfaz y guarda lo que confirme ese desmontaje.
    ///
    /// Va después del guardado de ciclo de vida y de cerrar las tareas: lo ya
    /// confirmado está a salvo aunque una limpieza de la app falle. En ese caso el
    /// pánico se propaga después de publicar lo que entregó el resto del desmontaje.
    fn close_mounted_ui(&mut self) {
        let mut panics = FirstPanic::new();
        panics.run(|| self.tree.teardown());
        if panics.happened() {
            crate::state::persistence::flush_after_teardown_panic();
        }
        panics.resume();
        // Cambios confirmados por el propio desmontaje (tareas, IME, limpiezas):
        // última oportunidad antes de terminar. Presupuesto propio: el cierre
        // de tareas pudo tardar más que el del primer guardado.
        self.persist_teardown_changes("exiting");
    }

    /// Cierra la sesión de tareas propia de esta `App` (§6.1/§10, I-31).
    ///
    /// Pasa la celda compartida a `Closed` y toma la sesión SOLO si estaba
    /// `Open` (una sola vez entre `exiting` y `Drop`); el cierre corre FUERA
    /// del lock de la celda y de los locks de estado. La sesión headless del
    /// proceso no se toca.
    ///
    /// TAREA 010-C: el cierre no espera a las tareas activas
    /// ([`APP_SESSION_CLOSE_DEADLINE`] es cero). Las encoladas se retiran sin
    /// correr, las activas reciben la cancelación cooperativa y sus resultados
    /// administrados por el motor se descartan por época. Una tarea que ignore
    /// la cancelación sigue en su worker; cuando retorna, el pool retira la
    /// sesión y emite el informe residual `[R03-B7] residual done`.
    ///
    /// Devuelve `true` si esta llamada la cerró y emitió el `ShutdownReport`.
    fn close_owned_task_session(&mut self) -> bool {
        let session = {
            let mut cell = self
                .task_session_cell
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *cell, SessionCell::Closed)
        };
        let opened = matches!(session, SessionCell::Open(_));
        if let SessionCell::Open(session) = session {
            // R03-B7: el `ShutdownReport` deja de descartarse. `elapsed_*`
            // mide lo que tardó el cierre, `still_running` las tareas que
            // seguían activas al retornar y `residual_tasks` las de todas las
            // sesiones cerradas aún pendientes. `stderr` es el canal que ya
            // usa esta App en host y en logcat.
            let started = SystemTime::now();
            let session_id = session.id();
            let report = session.close_detached(Box::new(move |done| {
                eprintln!(
                    "[R03-B7] residual done session={:?} residual={} total_ms={}",
                    session_id,
                    done.residual,
                    done.total.as_millis(),
                );
            }));
            let finished = SystemTime::now();
            let load = session.executor_load();
            eprintln!(
                "[R03-B7] shutdown mode=detached session={:?} cancelled={} finished_in_time={} \
                 still_running={} legacy_still_running={} elapsed_ms={} elapsed_us={} \
                 deadline_ms={} busy_workers={}/{} queued={}/{} closed_sessions={} \
                 residual_tasks={} start_unix_ms={} end_unix_ms={}",
                session_id,
                report.cancelled,
                report.finished_in_time,
                report.still_running,
                report.legacy_still_running,
                report.elapsed.as_millis(),
                report.elapsed.as_micros(),
                APP_SESSION_CLOSE_DEADLINE.as_millis(),
                load.executing,
                load.workers,
                load.queued,
                load.queue_capacity,
                load.closed_sessions,
                load.residual_tasks,
                unix_millis(started),
                unix_millis(finished),
            );
        }
        opened
    }

    /// Teardown FINAL del menú nativo macOS (`exiting`/`Drop`).
    ///
    /// Retira el presenter/handle y libera el proxy reservado. Idempotente.
    #[cfg(target_os = "macos")]
    fn teardown_mac_selection_menu(&mut self) {
        self.remove_mac_selection_menu();
        self.mac_selection_menu_proxy = None;
    }

    /// Drena COMO MUCHO un evento del presenter de menú nativo (W1) en el
    /// hilo UI.
    ///
    /// Es el punto único de `poll_platform_selection_menu` en `App`: sin
    /// presenter o sin sesión activa es no-op (`false`); con un evento válido
    /// W1 limpia la sesión y aplica acción/dismiss/fallback una sola vez. Pasa
    /// el serial del long press activo (`None` sin gesto confirmado), el widget
    /// bajo el dedo durante el gesto táctil (`None` sin captura) y el último
    /// cierre de captura táctil (`None` sin cierre): así un `Dismiss`
    /// espontáneo puede reabrir de forma acotada, un `Dismiss` causado por
    /// arrastrar un tirador solo libera la sesión nativa y un tap/cancel sin
    /// slop resuelve el pendiente aunque no llegue un evento nuevo. Devuelve
    /// `true` si hay que repintar.
    fn poll_selection_menu(&mut self) -> bool {
        let gesture_serial = self.input.active_long_press_serial();
        let drag_target = self.input.touch_drag_target();
        let capture_end = self.input.touch_capture_end();
        crate::text_selection::poll_platform_selection_menu_with_capture(
            &mut self.tree,
            gesture_serial,
            drag_target,
            capture_end,
        )
    }

    /// Teardown explícito del backend JNI del clipboard Android (idempotente).
    ///
    /// Retira el guard con `take()`, cierra el gate
    /// (`set_foreground(false)`) y lo limpia. `clear` sólo suelta el clon de
    /// `AndroidApp` (no llama a Java) y no retira una instalación más nueva si
    /// una identidad posterior la reemplazó. Se usa en
    /// [`ApplicationHandler::exiting`] y como red de seguridad en [`Drop`].
    #[cfg(target_os = "android")]
    fn teardown_android_clipboard(&mut self) {
        let guard = self.android_clipboard.take();
        crate::android_clipboard::set_foreground(false);
        if let Some(guard) = guard {
            crate::android_clipboard::clear(guard);
        }
    }

    /// Marca frame pendiente desde una fuente EXTERNA (evento, input, resize,
    /// drain, reintento de present). Renueva el presupuesto de asentamiento
    /// post-layout: una mutación externa justifica un nuevo ciclo acotado.
    fn mark_dirty(&mut self) {
        mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
    }
}

/// Red de seguridad del ciclo de vida (macOS y Android).
///
/// Se ejecuta al soltar la `App`: en la salida normal/`exiting` los recursos
/// ya fueron retirados con `take()` (no-op aquí); si `run_app` termina por
/// pánico o por una ruta que no pasó por
/// [`ApplicationHandler::exiting`], este `Drop` los limpia de forma explícita
/// e idempotente.
///
/// macOS: `teardown_mac_selection_menu` retira el presenter W1 (su `Drop`/
/// `hide` cancela el `NSMenu` en tracking) y libera el handle y el proxy
/// reservado. No toca Android.
///
/// Clipboard: primera acción del cuerpo Android, para que ninguna salida deje
/// el backend soportado con el gate abierto. `clear` sólo suelta el clon de
/// `AndroidApp` (no llama a Java).
///
/// Menú nativo: `teardown_android_action_mode` retira el presenter W1 y
/// programa `hideSelectionActionMode` + `enableSelectionActionMode(0)`
/// best-effort; es idempotente con `exiting`.
///
/// El `Drop` de `AndroidImeBridge` solo desactiva estado y retira el router:
/// NO llama a Java (la Activity puede estar ya destruida y
/// `run_on_java_main_thread` no garantiza entrega). `destroy` sí programa el
/// `endTextInput` + `enableTextInputBridge(0)` best-effort; llamarlo desde
/// aquí es el mínimo seguro, sin prometer que Java lo ejecute en un unwind.
///
/// En Android sin esos recursos instalados el cuerpo no hace nada; en desktop
/// solo corre el teardown macOS.
impl Drop for App {
    fn drop(&mut self) {
        // R03 §10/I-31: cerrar la sesión de esta `App` UNA sola vez, fuera de
        // locks de estado y con plazo acotado. El `take()` garantiza que
        // `exiting` y `Drop` no la cierren dos veces. Nunca toca la sesión
        // headless del proceso.
        self.close_owned_task_session();
        // R03 §A.7: lo primero, desligar el hub si esta `App` lo ligó.
        // Idempotente con `exiting`; soltar la guarda sin `release` también
        // desliga por su propio `Drop`.
        if let Some(mut binding) = self.hub_binding.take() {
            binding.release();
        }
        self.saved_state.close();
        #[cfg(target_os = "macos")]
        self.teardown_mac_selection_menu();
        #[cfg(target_os = "android")]
        self.teardown_android_clipboard();
        // Recorre el árbol; en cuarentena el guard ya se retiró aparte.
        #[cfg(target_os = "android")]
        if !self.quarantined {
            self.teardown_android_action_mode();
        }
        #[cfg(target_os = "android")]
        if let Some(mut bridge) = self.android_ime.take() {
            bridge.destroy();
        }
    }
}

impl ApplicationHandler<EngineEvent> for App {
    /// La ventana y la superficie DEBEN crearse aquí, con el loop ya activo.
    ///
    /// # Android: `resumed` llega MÚLTIPLES veces
    ///
    /// Arranque Y cada vuelta de background (winit lo emite por cada
    /// `InitWindow` del glue). La DECISIÓN de lifecycle (docs del módulo):
    /// con ventana ya existente, la superficie murió en [`App::suspended`]
    /// — se RE-CREA el renderer completo (patrón canónico `Option<Renderer>`
    /// de los ejemplos android de winit 0.30) conservando el árbol/input/
    /// escena; `build_ui` ya se consumió y no se vuelve a correr. En
    /// desktop el estado `window.is_some()` en `resumed` no ocurre (una
    /// sola llamada), así que esta rama es un no-op en macOS.
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        eprintln!(
            "[R03-B7-LIFECYCLE] resumed ts_ms={}",
            unix_millis(SystemTime::now())
        );
        // Cierre en marcha: no se recrea nada gráfico. Si `finish()` falló
        // tras un error fatal, la reanudación es la ocasión de reintentarlo.
        #[cfg(target_os = "android")]
        if self.stopped() {
            if self.close_needs_retry() {
                self.request_android_close();
            }
            return;
        }
        // Wakes: la reanudación suelta la retención de `suspended`; lo
        // pendiente se entrega en la próxima pasada de `about_to_wait`.
        self.tree.release_wakes();
        // Volver al foreground: la preferencia de movimiento reducido pudo
        // cambiar en Ajustes mientras la app estaba en background.
        self.refresh_reduced_motion_preference();
        // Clipboard Android: `Resumed` NO habilita el backend por sí solo (la
        // Activity puede reanudarse sin foco real de ventana). El gate se abre
        // únicamente con `WindowEvent::Focused(true)`; aquí sólo se documenta
        // la política (no-op).
        #[cfg(target_os = "android")]
        self.apply_clipboard_lifecycle(ClipboardForegroundEvent::Resumed);
        // Menú nativo: la Activity vuelve a primer plano. El gate NO muestra
        // nada por sí solo; solo habilita que un gesto posterior pueda usar el
        // presenter (sin foco real `Focused(true)` volverá a cerrarlo).
        #[cfg(target_os = "android")]
        if let Some(guard) = self.android_action_mode.as_mut() {
            guard.set_foreground(true);
        }
        if let Some(window) = self.window.clone() {
            // REANUDACIÓN: re-crear SOLO el renderer (superficie nueva),
            // con el MISMO helper que usa la recuperación de
            // `SurfaceLost`/`DeviceLost` en `render_frame`.
            if self.renderer.is_none() {
                // `recreate_renderer` consume su propia `Arc<Window>`: se pasa
                // un clon explícito para conservar `window` y poder instalar el
                // presenter macOS después (orden renderer → install).
                #[cfg(feature = "qa-fault-injection")]
                if crate::qa_faults::take(crate::qa_faults::Fault::Resume) {
                    self.abort(EngineError::NoAdapter, event_loop);
                    return;
                }
                if let Err(err) = self.recreate_renderer(Arc::clone(&window), event_loop) {
                    self.abort(err, event_loop);
                    return;
                }
                // Primer frame sobre la superficie nueva: el renderer
                // arranca con atlas vacío y `uploaded_key = None`, así
                // que re-subye toda la escena la primera vez.
                // Lifecycle IME: la surface/ventana puede haber perdido el
                // teclado durante la pausa; se olvida el estado aplicado
                // (y se marca el serial vigente como consumido) para que el
                // poll del siguiente frame vuelva a pedir `true` si el
                // editor sigue enfocado y con teclado, sin arrastrar una
                // petición vieja. Si el usuario lo había cerrado, el editor
                // ya no lo quiere (`publish_keyboard_visible`).
                //
                // NO se abre el IME aquí a mano: winit exige una ventana con
                // foco real y el espejo `ime_allowed_state=false` debe
                // coincidir con lo que se pidió a la plataforma. Si se
                // mostrara el teclado antes del primer redraw sin actualizar
                // el espejo, retirar la intención en ese intervalo
                // (`allow == applied == false`) no ocultaría Java. La
                // apertura la centraliza el PRIMER `sync_ime_state`
                // (`render_frame`, antes de los early returns): él evalúa
                // `should_allow_ime` + `Window::has_focus`, decide
                // `show`/`refresh` y actualiza `ime_allowed_state`/`seen` en
                // la misma transición. `mark_dirty` garantiza ese primer
                // frame (ventana viva o alta; `Focused(true)` cubre el foco).
                self.ime_allowed_state = false;
                self.ime_request_seen = self.tree.ime_request_serial();
                self.mark_dirty();
            }
            // F14b + IME: se ejecuta también en el early-return con renderer ya
            // vivo (Resumed puede llegar sin que la superficie muriera): la
            // vista existe y el scale está disponible → refrescar insets y
            // mantener la vigilancia si la lectura es válida e IME visible.
            // `ensure` no crea una obligación de petición: esa sólo nace de un
            // `set_ime_allowed` real (p. ej. el sync del frame siguiente).
            #[cfg(target_os = "android")]
            {
                let scale = self.window.as_ref().map(|w| w.scale_factor() as f32);
                if let Some(scale) = scale {
                    let focused = self
                        .window
                        .as_ref()
                        .is_some_and(|window| window.has_focus());
                    self.poll_and_watch_ime(scale, focused);
                }
            }
            // macOS: si un `WindowEvent::Destroyed` retiró el presenter y
            // winit entrega una ventana viva de nuevo, se reinstala sobre la
            // MISMA `Arc<Window>` antes de volver al loop.
            #[cfg(target_os = "macos")]
            self.install_mac_selection_menu(&window);
            if let Some(handler) = self.on_resume.as_mut() {
                handler();
            }
            return; // ventana ya existente: el renderer se re-creó si hacía falta.
        }
        // Tras `recreate()` la ventana puede tener ya el foco sin que esta
        // Activity reciba el aviso. Se pide antes de crear la ventana: la
        // respuesta se atiende al terminar `resumed`, con la ventana lista.
        #[cfg(target_os = "android")]
        if let Some(app) = self.android_app.as_ref() {
            crate::android_back::resend_window_focus(app);
        }

        #[cfg(feature = "qa-fault-injection")]
        if crate::qa_faults::take(crate::qa_faults::Fault::Window) {
            self.abort(EngineError::NoAdapter, event_loop);
            return;
        }
        let window = match event_loop.create_window(
            Window::default_attributes()
                .with_title(self.config.title.clone())
                // Nace OCULTA: una ventana invisible no se compone en pantalla,
                // así que AppKit no puede mostrar contenido sin pintar (flash
                // gris del arranque). `set_visible(true)` llega tras el primer
                // present exitoso (ver `pending_show`).
                .with_visible(false)
                // Tamaño lógico: en Retina winit lo multiplica por el scale factor.
                .with_inner_size(winit::dpi::LogicalSize::new(1024.0, 640.0)),
        ) {
            Ok(window) => Arc::new(window),
            Err(err) => {
                self.abort(EngineError::from(err), event_loop);
                return;
            }
        };

        let mut renderer = match Renderer::new(window.clone(), event_loop.owned_display_handle()) {
            Ok(renderer) => renderer,
            Err(err) => {
                self.abort(err, event_loop);
                return;
            }
        };
        // F02: el renderer mide pack/submit solo si hay observer. Se aplica en
        // TODOS los `Renderer::new` (este y `recreate_renderer`).
        renderer.set_timings_enabled(self.frame_observer.is_some());

        self.renderer = Some(renderer);

        // Accesibilidad (macOS): el adaptador DEBE crearse con la ventana
        // todavía oculta — `Adapter::with_event_loop_proxy` paniquea si ya es
        // visible. Aquí se cumple por construcción: la ventana se creó con
        // `with_visible(false)` y `set_visible(true)` no llega hasta el
        // primer present confirmado (`pending_show`, en `RedrawRequested`).
        // `resumed` corre una sola vez en macOS, así que no hay re-creación.
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(proxy) = self.a11y_proxy.take() {
            self.a11y = Some(crate::a11y_macos::create_adapter(
                event_loop, &window, proxy,
            ));
        }

        // Construcción de la UI (Fase 2): el builder de la config corre UNA
        // vez con el árbol vacío, antes del primer frame. `take()` garantiza
        // que un `resumed` repetido (móvil) no la vuelva a consumir.
        if let Some(build_ui) = self.config.build_ui.take() {
            build_ui(&mut self.tree);
        }
        // UI montada: los intents guardados (el de arranque) se entregan en
        // una vuelta posterior, con fase propia. Idempotente.
        self.android_intents.mark_mounted();
        #[cfg(all(target_os = "android", feature = "a11y-android"))]
        if let (Some(handle), Some(android_app)) =
            (self.semantics_handle.as_ref(), self.android_app.as_ref())
        {
            let mut initial =
                handle.with_store(|store| crate::semantics::project_semantics(&self.tree, store));
            crate::semantics::scale_tree_update_bounds(
                &mut initial,
                window.scale_factor(),
                [0.0, 0.0],
            );
            self.android_a11y = crate::a11y_android::AndroidA11y::install(
                android_app.vm_as_ptr(),
                android_app.activity_as_ptr(),
                initial,
                self.android_a11y_proxy
                    .clone()
                    .expect("runner Android reservó el proxy de accesibilidad"),
            );
        }

        self.window = Some(window.clone());
        #[cfg(windows)]
        if let Some(callback) = self.on_window.take() {
            callback(&window);
        }
        // macOS: instalar el presenter nativo de selección UNA vez, con la
        // ventana real ya creada y el proxy reservado en `run`. Se hace
        // después de `build_ui` (árbol listo) y antes del primer frame. Si
        // AppKit no expone `NSView`, no se instala y W1 conserva el menú
        // engine.
        #[cfg(target_os = "macos")]
        self.install_mac_selection_menu(&window);
        if let Some(handler) = self.on_resume.as_mut() {
            handler();
        }
        // Primer frame tras `resumed`: `about_to_wait` consumirá el dirty.
        // Salvo en Win32, tras el primer present exitoso se muestra
        // ya pintada (`pending_show`).
        self.mark_dirty();
        // Win32 no entrega WM_PAINT de forma fiable a una ventana oculta.
        // AccessKit ya está instalado y el renderer está listo.
        if cfg!(windows) {
            window.set_visible(true);
            window.request_redraw();
        } else {
            self.pending_show = Some(FIRST_SHOW_MAX_ATTEMPTS);
        }
        // F14b: primera lectura de insets en Android (la vista ya existe y el
        // scale está disponible tras crear la ventana). Si fuese una lectura
        // válida con IME visible, mantiene la vigilancia; con una ventana
        // recién creada no hay teclado, así que no crea timers.
        #[cfg(target_os = "android")]
        {
            let focused = window.has_focus();
            self.poll_and_watch_ime(window.scale_factor() as f32, focused);
        }
        // F11: kick inicial de animación — UN redraw adicional si hay
        // handler (`about_to_wait` ya pidió el primero vía `dirty`); a
        // partir de ahí el encadenamiento lo hace el propio handler
        // devolviendo `true` en cada frame. Sin handler: nada que pedir
        // (flujo clásico bit-idéntico).
        if self.on_frame.is_some() {
            window.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if ime_trace_enabled() {
            match &event {
                WindowEvent::Ime(ime) => eprintln!("[ime-trace] WindowEvent::Ime({ime:?})"),
                WindowEvent::KeyboardInput { event, .. } => eprintln!(
                    "[ime-trace] KeyboardInput(logical_key={:?}, text={:?}, state={:?}, repeat={})",
                    event.logical_key, event.text, event.state, event.repeat
                ),
                _ => {}
            }
        }
        // Antes de cualquier salida anticipada: no puede perderse un evento.
        #[cfg(target_os = "android")]
        let back = self.completes_back_press(&event);
        // Cierre en marcha: solo se atiende la pérdida de foco (cierra IME y
        // clipboard). Back o recuperar el foco reintentan `finish()` si había
        // fallado; va antes
        // de exigir ventana porque el error pudo ocurrir al crearla.
        #[cfg(target_os = "android")]
        if self.stopped() && !matches!(event, WindowEvent::Focused(false)) {
            let retry = match &event {
                WindowEvent::Focused(focused) => *focused,
                _ => back,
            };
            if retry && self.close_needs_retry() {
                self.request_android_close();
            }
            return;
        }
        let Some(active_window_id) = self.window.as_ref().map(|window| window.id()) else {
            return;
        };
        if active_window_id != window_id {
            return;
        }
        // Un único instante por evento: el long press arma su deadline con el
        // mismo reloj que luego usa el scheduler de `about_to_wait`.
        let now = Instant::now();
        self.tree.set_clock_now(now);
        // The recovery window is exactly the next WindowEvent, not merely
        // the next keyboard event.
        let ime_commit_before_event = std::mem::replace(&mut self.ime_commit_before_key, false);

        // Accesibilidad (macOS): el adaptador debe ver TODOS los eventos de
        // ventana y ANTES que la app (contrato de `Adapter::process_event`):
        // filtra internamente foco/ocultación/cierre y mantiene su estado de
        // activación. Préstamos disjuntos: `window` (de `self.window`) y
        // `self.a11y` son campos distintos.
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(adapter) = self.a11y.as_mut()
            && let Some(window) = self.window.as_ref()
        {
            crate::a11y_macos::process_window_event(adapter, window, &event);
        }

        // R03-B7: Back de Android. winit/android-activity marca KEYCODE_BACK
        // como `Handled` y la Activity nunca recibe `onDestroy`. Se actúa al
        // SOLTAR una pulsación válida (ver `BackPresses`) y ANTES del ruteo de
        // teclado: el motor decide IME/editor → menú de selección → handler de
        // app → `finish()`. Con `OnBackInvokedCallback` llega por `user_event`.
        #[cfg(target_os = "android")]
        if back {
            self.handle_android_back(event_loop);
            return;
        }

        // ---- Fase 4/5/6: input ANTES del manejo existente -----------------
        // Hover/click/scroll/touch y teclado sobre el árbol. Borrow por campos
        // disjuntos: `window` (shared), `renderer` (shared para la viewport)
        // y `input`/`tree` (mut) no se pisan. `Touch` solo llega en Android
        // (la máquina táctil del InputState lo procesa); en desktop el
        // backend jamás lo emite.
        match &event {
            WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorEntered { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::PinchGesture { .. }
            | WindowEvent::DoubleTapGesture { .. }
            | WindowEvent::Touch { .. }
            // Fase 6: teclado — ruteo al widget enfocado (input.rs decide
            // el repaint); el filtrado de `is_synthetic` vive en input.rs.
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::ModifiersChanged { .. } => {
                if let Some(window) = self.window.as_ref()
                    && let Some((width, height)) =
                        self.renderer.as_ref().map(Renderer::logical_size)
                {
                    let scale_factor = window.scale_factor();
                    // Cocoa's dead-key path can call insertText (winit:
                    // Ime::Commit) and then doCommandBySelector(deleteBackward:).
                    // winit 0.30.13 may expose only the latter's Released
                    // event. Replay a Pressed immediately before that release,
                    // but only for Backspace/Delete and only when no keyboard
                    // event has intervened since the commit. In particular,
                    // Enter confirms Japanese conversion and must not submit.
                    if let WindowEvent::KeyboardInput {
                        device_id,
                        event: key_event,
                        is_synthetic,
                    } = &event
                    {
                        let missing_delete_press = recover_delete_press(
                            ime_commit_before_event, *is_synthetic, key_event.state, &key_event.logical_key,
                        );
                        if missing_delete_press {
                            let mut press = key_event.clone();
                            press.state = winit::event::ElementState::Pressed;
                            press.repeat = false;
                            let press_event = WindowEvent::KeyboardInput {
                                device_id: *device_id,
                                event: press,
                                is_synthetic: false,
                            };
                            let replay = self.input.handle_window_event_at(
                                &mut self.tree,
                                [width, height],
                                &press_event,
                                scale_factor,
                                now,
                            );
                            if replay.repaint {
                                mark_external_dirty(
                                    &mut self.dirty,
                                    &mut self.post_layout_settle_budget,
                                );
                            }
                        }
                    }
                    let outcome = self.input.handle_window_event_at(
                        &mut self.tree,
                        [width, height],
                        &event,
                        scale_factor,
                        now,
                    );
                    // Escape actúa como Back en desktop cuando ningún
                    // widget enfocado consumió la tecla. Los handlers de la
                    // app conservan la misma pila LIFO que el Back Android.
                    #[cfg(not(target_os = "android"))]
                    let escape_consumed = matches!(
                        &event,
                        WindowEvent::KeyboardInput { event, is_synthetic: false, .. }
                            if event.state == winit::event::ElementState::Pressed
                                && matches!(
                                    &event.logical_key,
                                    winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
                                )
                    ) && !outcome.repaint && self.tree.try_invoke_back_handlers();
                    #[cfg(target_os = "android")]
                    let escape_consumed = false;
                    // Cursor visual SOLO en transiciones (no por evento).
                    if outcome.cursor_changed {
                        window.set_cursor(self.input.cursor_icon());
                    }
                    // Hover/click/scroll o tecla consumida que cambian algo →
                    // un frame nuevo.
                    if outcome.repaint || escape_consumed {
                        mark_external_dirty(
                            &mut self.dirty,
                            &mut self.post_layout_settle_budget,
                        );
                    }
                }
            }
            _ => {}
        }

        match event {
            WindowEvent::CloseRequested => self.close(event_loop),
            // La ventana fue destruida: el presenter macOS depende de su
            // `NSView`, así que se retira ahora (conservando el proxy para una
            // posible reinstalación). En otros targets no hay nada que hacer.
            WindowEvent::Destroyed => {
                #[cfg(target_os = "macos")]
                self.remove_mac_selection_menu();
            }
            // Resize en píxeles físicos: Retina incluido. El cambio de tamaño
            // invalida el frame anterior → repintar (sin artefactos de
            // swapchain viejo: `renderer.resize` reconfigura la superficie).
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size);
                }
                mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
                // F14b: en Android la ventana (y su vista) ya existen: los
                // insets del sistema pueden haber cambiado con el tamaño.
                #[cfg(target_os = "android")]
                {
                    let scale = self
                        .window
                        .as_ref()
                        .map(|window| window.scale_factor() as f32)
                        .unwrap_or(1.0);
                    // Sólo una lectura VÁLIDA con IME visible arma el watchdog;
                    // un fallo de JNI no se deriva del store previo.
                    let focused = self
                        .window
                        .as_ref()
                        .is_some_and(|window| window.has_focus());
                    self.poll_and_watch_ime(scale, focused);
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.set_scale_factor(scale_factor);
                }
                mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
                // F14b: en Android el cambio de DPI debe re-leer los insets
                // FÍSICOS y republicarlos LÓGICOS con el nuevo scale (mismo
                // helper que `Resized`). El teclado sigue en su canal
                // independiente: esta relectura no lo suma a la safe area ni
                // lo usa para los márgenes de raíz. También es una lectura
                // válida más: mantiene la vigilancia si el IME está visible.
                #[cfg(target_os = "android")]
                {
                    let scale = scale_factor as f32;
                    let focused = self
                        .window
                        .as_ref()
                        .is_some_and(|window| window.has_focus());
                    self.poll_and_watch_ime(scale, focused);
                }
            }
            // Transiciones de visibilidad: al activarse la ventana o volver a
            // estar expuesta (p. ej. reabrir tras Cmd+H) AppKit no garantiza
            // que el último frame presentado siga compuesto, y ese estado no
            // dispara `Resized`. Repintar en estas transiciones es el patrón
            // canónico (egui/iced): un frame por transición, cero CPU quieta.
            WindowEvent::Focused(true) => {
                // Actividad de ventana del árbol (wakes): entrega
                // `WindowActivity { active: true }` al slot interno del
                // enfocado. El FOCO del árbol no se toca.
                self.tree.set_window_active(true, now);
                // Al recuperar foco se re-consulta `prefers-reduced-motion`
                // (el usuario pudo cambiarlo con la app en background).
                self.refresh_reduced_motion_preference();
                // Clipboard Android: el evento ES el foco REAL de ventana (no
                // `Resumed`), así que es el único punto que abre el gate.
                #[cfg(target_os = "android")]
                self.apply_clipboard_lifecycle(ClipboardForegroundEvent::FocusGained);
                // Menú nativo: el foco real de ventana es el único estado en
                // el que el presenter puede mostrar/schedule Java. La
                // reconciliación del `ActionMode` destruido por una pérdida
                // transitoria vive en Java: aquí solo se reabre el gate.
                #[cfg(target_os = "android")]
                if let Some(guard) = self.android_action_mode.as_mut() {
                    guard.set_foreground(true);
                }
                mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
                // El frame siguiente ya verá `Window::has_focus == true`; si el
                // editor sigue siendo el dueño/foco del árbol y el estado
                // aplicado quedó en `false` por `Focused(false)`, el poll
                // reabre el IME con la política existente (no depende de un
                // serial pendiente, que se canceló al perder el foco). Un
                // teclado que cerró el usuario ya no tiene dueño: no se abre.
                // F14b: la ventana gana el foco (Android: al volver de
                // background) — refrescar insets y repintar.
                #[cfg(target_os = "android")]
                {
                    let scale = self
                        .window
                        .as_ref()
                        .map(|window| window.scale_factor() as f32)
                        .unwrap_or(1.0);
                    // Recuperar el foco con el teclado aún visible mantiene el
                    // watchdog si la lectura es VÁLIDA. El evento ES la
                    // ganancia de foco: se pasa `true` sin depender de si
                    // `has_focus` ya se actualizó. `ensure` no crea
                    // obligaciones de petición (sólo un set_ime_allowed real).
                    self.poll_and_watch_ime(scale, true);
                }
            }
            // Al PERDER el foco de la ventana se CANCELA cualquier petición
            // pendiente consumiendo el serial vigente. Consumir el serial solo
            // no bastaría (con `applied == false` y `allow == true` el poll
            // reabriría): por eso `sync_ime_state` además exige
            // `Window::has_focus` para abrir. En Android con puentes nativos la
            // pérdida es TRANSITORIA: no se termina la sesión IME ni se
            // cancelan gestos si el menú sigue vivo (ver `FocusLossDecision`).
            // En desktop/legacy se oculta el teclado y se resetea el estado. Al
            // volver, `Focused(true)` marca dirty y el poll re-evalúa el IME con
            // la política existente (editor enfocado en el árbol → se vuelve a
            // pedir el teclado).
            //
            // Composición IME: perder el foco de VENTANA no cancela la del
            // árbol ([`WidgetTree::ime_composition_owner`]); el SO puede
            // reanudarla al recuperar el foco y cancelarla aquí perdería el
            // preedit. El foco del árbol NO se toca (contrato histórico).
            WindowEvent::Focused(false) => {
                // Actividad de ventana del árbol (wakes): `WindowActivity
                // { active: false }`. El foco del árbol NO se toca.
                self.tree.set_window_active(false, now);
                // Menú nativo Android: perder el foco de ventana es TRANSITORIO
                // (p. ej. lo provoca el IME). Se cierra el gate foreground para
                // no encolar Java, pero NO se cancela la ruta de selección: un
                // Dismiss real (Back/toque fuera) llega por `onPause`/callback.
                // `Focused(true)` reabre el gate; Java decide si recrea.
                #[cfg(target_os = "android")]
                if let Some(guard) = self.android_action_mode.as_mut() {
                    guard.set_foreground(false);
                }
                // Menú nativo macOS: perder el foco es TEMPORAL. Se cancela
                // la ruta W1 (hide/cancelTracking) pero el presenter y su
                // handle se conservan para el siguiente gesto. Si había una
                // ruta, se pide un frame para asentar los widgets retirados.
                #[cfg(target_os = "macos")]
                {
                    let cancelled = self.cancel_mac_selection_menu();
                    if cancelled {
                        mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
                    }
                }
                // Clipboard Android: sin foco real de ventana el backend deja
                // de ser accesible (fail closed). Se cierra ANTES de cualquier
                // otro manejo del evento.
                #[cfg(target_os = "android")]
                self.apply_clipboard_lifecycle(ClipboardForegroundEvent::FocusLost);
                // S0: perder el foco de ventana cancela cualquier captura
                // táctil nueva (drag táctil/long press) despachando Cancelled.
                // El foco del ÁRBOL no se toca. En Android con puente de
                // ActionMode y una INTERACCIÓN DE SELECCIÓN ACTIVA en este
                // árbol (ruta nativa ya mostrada, gesto diferido D4 con pending
                // o arrastre de tirador), la pérdida transitoria conserva esa
                // selección y el gesto táctil que la sostiene (un `Cancelled`
                // la destruiría).
                // Sin interacción activa, la pérdida cancela con normalidad los
                // gestos pendientes (long press, fling, hover, pressed). Un
                // cierre real llega por `Suspended`/`onPause`/blur.
                #[cfg(target_os = "android")]
                let selection_interaction_active =
                    crate::text_selection::selection_route_active(&self.tree)
                        || crate::text_selection::selection_gesture_pending(&self.tree);
                #[cfg(target_os = "android")]
                let focus_loss = FocusLossDecision::for_bridges(
                    self.android_ime.is_some(),
                    self.android_action_mode.is_some()
                        || self.android_action_mode_presenter.is_some(),
                    selection_interaction_active,
                );
                #[cfg(target_os = "android")]
                let cancel_touch = focus_loss.cancel_touch;
                #[cfg(not(target_os = "android"))]
                let cancel_touch = true;
                if cancel_touch {
                    let cancelled = self.input.cancel_touch_gestures(&mut self.tree);
                    if cancelled.repaint {
                        mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
                    }
                }
                // E3: perder el foco de ventana detiene el autoscroll; no se
                // pide más ticks hasta un nuevo `Moved` que lo justifique.
                self.tree.stop_autoscroll_all();
                self.ime_request_seen = self.tree.ime_request_serial();
                // Android con puente: la pérdida de foco es TRANSITORIA mientras
                // el puente IME siga instalado (evidencia: hideSoftInput oculta
                // el IME y el Popup se desprende sin cerrar la sesión). NO se
                // termina la sesión ni se ocultan visuales; el cierre real es
                // `Suspended`/`onPause`/blur. Sin puente, camino legacy de winit.
                #[cfg(target_os = "android")]
                {
                    if focus_loss.teardown_ime {
                        if let Some(bridge) = self.android_ime.as_mut() {
                            bridge.end_session(&mut self.tree, EndReason::FocusLost);
                            bridge.set_visible(false);
                            self.ime_allowed_state = false;
                        } else if self.ime_allowed_state {
                            if let Some(window) = self.window.as_ref() {
                                window.set_ime_allowed(false);
                            }
                            self.ime_allowed_state = false;
                        }
                    }
                }
                #[cfg(not(target_os = "android"))]
                if self.ime_allowed_state {
                    if let Some(window) = self.window.as_ref() {
                        window.set_ime_allowed(false);
                    }
                    self.ime_allowed_state = false;
                }
                // Android: los sondeos del IME pertenecen a una ventana con
                // foco y renderer vivos; sin foco no hay inset que converja ni
                // frame que pintar. Se cancelan TODAS las fases (también si
                // `ime_allowed_state` ya era `false`); `Focused(true)` vuelve
                // a armarlas si el teclado sigue visible o queda una petición
                // pendiente, sin exigir una petición IME nueva.
                #[cfg(target_os = "android")]
                self.cancel_ime_probes("focus_lost");
            }
            WindowEvent::Occluded(false) => {
                mark_external_dirty(&mut self.dirty, &mut self.post_layout_settle_budget);
            }
            // Pinta el estado actual. Un `RedrawRequested` NO re-marca `dirty`:
            // sin cambios nuevos no hay frame siguiente (CPU ~0% quieta). La
            // única excepción son los reintentos del primer present (ver
            // `advance_first_show`).
            WindowEvent::RedrawRequested => {
                let presented = self.render_frame(event_loop);
                // Antes de `on_frame`: la UI confirma una restauración solo
                // con un frame ya presentado.
                if presented {
                    self.saved_state.frame_presented();
                }
                // Error fatal en este frame: ni observer ni `on_frame`.
                #[cfg(target_os = "android")]
                if self.android_close.halted() {
                    return;
                }
                // F02: reporte del intento VÁLIDO (presentado o saltado), una
                // vez y ANTES de `on_frame`; nunca en errores fatales. El
                // callback no recibe árbol ni ventana.
                if self.frame_attempt_valid && self.fatal.is_none() {
                    self.notify_frame_observer(presented);
                }
                // Primera visibilidad: mostrar la ventana YA pintada, y solo
                // una vez (el flag se apaga en `advance_first_show`).
                if self.advance_first_show(presented)
                    && let Some(window) = &self.window
                {
                    window.set_visible(true);
                }
                // F11: con handler de animación, el frame recién renderizado
                // decide si encadena el siguiente (`request_redraw`) o
                // devuelve el loop a `Wait`. Sin handler: no-op (bit-idéntico
                // al flujo clásico). El mutate del árbol que el handler haga
                // se recoge en el PRÓXIMO `RedrawRequested` normal.
                if self.run_frame_handler()
                    && let Some(window) = &self.window
                {
                    // El waker de `request_redraw` despierta el loop dormido en
                    // `Wait`: frame siguiente sin `Poll` (0% CPU si el handler
                    // devuelve `false`).
                    window.request_redraw();
                }
                // R03-A (contrato §A.4): si el tramo de este frame dejó cursor
                // o cola, pedir el frame siguiente. El drenaje ligado a la App
                // ya no re-arma el wake, así que esta marca es la que mantiene
                // la continuación a ritmo de frames (sin bloquear el loop).
                if self.state.has_pending() {
                    self.mark_dirty();
                }
            }
            // IME (composición/commit de métodos de entrada y teclado
            // virtual): sin handler el motor enruta automáticamente al editor
            // enfocado; con handler se respeta el MODO MANUAL histórico (ver
            // `handle_ime_event`).
            WindowEvent::Ime(ime) => {
                self.ime_commit_before_key = matches!(ime, winit::event::Ime::Commit(_));
                let event = ImeEvent::from(ime);
                self.handle_ime_event(&event);
            }
            _ => {}
        }
    }

    /// Evento de usuario: drenaje reactivo (spec §3.3) y accesibilidad (macOS).
    ///
    /// El hook instalado en [`run`]/[`run_android`] despierta el loop desde
    /// el hilo que encoló la notificación; el drenaje (mutar el árbol) corre
    /// SIEMPRE aquí, en el hilo UI. Marcar `dirty` basta: winit invoca
    /// [`ApplicationHandler::about_to_wait`] tras procesar los eventos de la
    /// iteración y ahí se consume el flag pidiendo el `request_redraw` — no
    /// se pide ningún redraw desde este método. [`drain_ui`] devuelve `true`
    /// solo si había lote: sin notificaciones no se marca nada (el loop
    /// sigue en `Wait`, 0% CPU).
    ///
    /// En macOS el mismo canal entrega los eventos del adaptador AccessKit
    /// ([`EngineEvent::A11y`]): se atienden sin marcar `dirty` (la
    /// accesibilidad no repinta), ver [`App::handle_a11y_event`].
    #[cfg_attr(not(target_os = "android"), allow(unused_variables))]
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: EngineEvent) {
        // Drenaje con bindings (spec §4): además de aplicar las mutaciones
        // del lote, `drain_ui` ejecuta los bindings reactivos contra el
        // árbol. El préstamo por campos (`state` / `tree`) es válido.
        match event {
            EngineEvent::StateDrain => {
                if crate::state::binding::drain_ui(&self.state, &mut self.tree) {
                    self.mark_dirty();
                }
                // La sincronización semántica (contrato 2D §4.5) NO se hace
                // aquí: se ejecuta UNA vez por frame en `render_frame`, tras
                // este drenaje y antes del layout/pintado.
            }
            #[cfg(any(windows, target_os = "macos"))]
            EngineEvent::A11y(event) => self.handle_a11y_event(event),
            #[cfg(all(target_os = "android", feature = "a11y-android"))]
            EngineEvent::AndroidA11yAction(request) => {
                if request.target_tree == accesskit::TreeId::ROOT {
                    let value = match request.data.as_ref() {
                        Some(accesskit::ActionData::Value(value)) => Some(value.as_ref()),
                        _ => None,
                    };
                    let handled = self.semantics_handle.as_ref().is_some_and(|handle| {
                        handle.with_store(|store| {
                            store.route_action_with_value(
                                &mut self.tree,
                                request.target_node,
                                request.action,
                                value,
                            )
                        })
                    });
                    if handled {
                        self.mark_dirty();
                    }
                }
            }
            #[cfg(target_os = "android")]
            EngineEvent::AndroidWindowSetupDone => {
                // Nuevo intento de convergencia para el primer inset real:
                // el setup ya se aplicó (o falló) y el próximo frame debe
                // leerlo sin esperar a un evento del sistema.
                self.android_insets_probe = ANDROID_INSETS_PROBE_BUDGET;
                self.mark_dirty();
            }
            // Puente JNI del IME Android: el callback nativo encoló comandos
            // y despertó el loop. No se toca el árbol ni la accesibilidad
            // aquí: `poll_android_ime` drena en el hilo UI al inicio del
            // frame. Basta marcar `dirty` (como el resto de fuentes externas).
            #[cfg(target_os = "android")]
            EngineEvent::AndroidImeWake => self.mark_dirty(),
            // Cerrando: no se llama a la app; el puente se cierra y lo
            // pendiente se descarta con motivo `closed`.
            #[cfg(target_os = "android")]
            EngineEvent::AndroidIntentWake => {
                if self.stopped() {
                    self.android_intents.shutdown();
                } else {
                    self.drain_android_intents();
                }
            }
            #[cfg(target_os = "android")]
            EngineEvent::AndroidInsetsChanged => self.on_android_insets_changed(),
            #[cfg(target_os = "android")]
            EngineEvent::AndroidPlatformBack => {
                use crate::android_back::{BackRoute, back_route};
                match back_route(self.stopped(), self.close_needs_retry()) {
                    BackRoute::Consume => {
                        self.tree.set_clock_now(Instant::now());
                        self.ime_commit_before_key = false;
                        self.handle_android_back(event_loop);
                    }
                    BackRoute::RetryFinish => self.request_android_close(),
                    BackRoute::Ignore => {}
                }
            }
            // Menú nativo de selección (W1). En macOS el handle solo AGENDA
            // `openPending:` en el main run loop y devuelve `true`: no se marca
            // dirty, porque todavía no hay evento que drenar y el popup correrá
            // en una vuelta posterior SIN `&mut App`/árbol. Si devuelve
            // `false` (wake final/redundante: acción, dismiss, show-failed o
            // petición ya cancelada), se marca `dirty` para que `render_frame`
            // ejecute `poll_selection_menu` y W1 drene/consuma el evento.
            // Android conserva su wake directo a `dirty`/pump. No hay préstamos
            // del `WidgetTree` en ninguna rama.
            EngineEvent::SelectionMenuWake => {
                #[cfg(target_os = "macos")]
                {
                    let scheduled_open = self
                        .mac_selection_menu
                        .as_ref()
                        .is_some_and(|handle| handle.handle_selection_menu_wake());
                    if selection_menu_wake_marks_dirty(scheduled_open) {
                        self.mark_dirty();
                    }
                }
                #[cfg(not(target_os = "macos"))]
                self.mark_dirty();
            }
        }
    }

    /// Render event-driven: solo pedimos frame si hay algo que repintar.
    ///
    /// Android: las fases del IME (obligación de petición acotada y watchdog
    /// del teclado visible) programan el deadline más temprano para dormir en
    /// `WaitUntil`. Al vencer se toma qué fases están vencidas y se hace UNA
    /// lectura de insets; cada fase se consume/actualiza por separado (una
    /// lectura de watchdog no destruye la obligación de una petición y
    /// viceversa). Sin deadlines el loop se fija SIEMPRE en `Wait` — también
    /// tras una cancelación (`Focused(false)`, `Suspended`) —, nunca se deja
    /// un `WaitUntil` vencido girando en CPU. La animación/first-show siguen
    /// usando `request_redraw`; no se instala `Poll`.
    ///
    /// S0: el long press táctil (host y Android) añade su propio deadline. El
    /// fling táctil añade el suyo mientras quede momentum. En cada vuelta se
    /// sondean con [`App::poll_long_press`] y [`App::poll_scroll_fling`] (sin
    /// deadline son no-op y no marcan dirty) y el `ControlFlow` usa el MÍNIMO
    /// entre IME, long press y fling. Un despertar sin handlers no repinta:
    /// solo los cambios/`repaint` reales marcan `dirty`.
    ///
    /// Sin superficie (P080) no se pide ningún frame y el reloj de animaciones
    /// no despierta el loop: ver [`App::run_turn`].
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Cierre en marcha: ni timers ni animaciones ni frames. El loop duerme
        // hasta el siguiente evento de ciclo de vida.
        #[cfg(target_os = "android")]
        if self.stopped() {
            self.dirty = false;
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        let turn = self.run_turn(Instant::now());
        event_loop.set_control_flow(match turn.deadline {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::Wait,
        });
        if turn.redraw
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    /// Android: la app pasa a background (winit lo emite por cada
    /// `TerminateWindow` del glue — el `ANativeWindow` MUERE aquí).
    ///
    /// DECISIÓN de lifecycle: soltar el renderer COMPLETO
    /// (`renderer = None`) es el patrón canónico de los ejemplos android de
    /// winit 0.30 — device, surface y pipelines mueren con el NativeWindow
    /// y re-usarlos tras la reanudación pinta sobre memoria inválida.
    /// Sobreviven el `WidgetTree`, el `InputState` y la `Scene` (la UI no
    /// se reconstruye: `build_ui` ya se consumió y los contadores del árbol
    /// no se tocan); en [`ApplicationHandler::resumed`] se re-crea solo el
    /// renderer. `dirty` también se apaga: nada que pintar mientras la app
    /// no está visible (y el loop dormido en `Wait` deja la CPU en 0% en
    /// background — sin frames fantasma al no haber ventana). El campo de
    /// animación `frame_last` también se resetea: el tiempo en background no
    /// cuenta como dt del primer frame tras reanudar.
    ///
    /// Desktop JAMÁS recibe `Suspended` (la implementación default del trait
    /// era vacía): este override no cambia nada en macOS.
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        #[cfg(feature = "qa-fault-injection")]
        crate::qa_faults::panic_if(crate::qa_faults::Fault::PanicSuspended);
        self.persist_for_lifecycle("suspended");
        // R03-B7: la suspensión NO cierra la sesión de tareas (no hay
        // `ShutdownReport` aquí); solo se registra la transición para
        // distinguir background de cierre real.
        eprintln!(
            "[R03-B7-LIFECYCLE] suspended ts_ms={}",
            unix_millis(SystemTime::now())
        );
        // Wakes: en background no hay frames ni sleeps útiles. Se marca la
        // ventana inactiva y se retiene la entrega/deadlines hasta `resumed`.
        self.tree.set_window_active(false, Instant::now());
        self.tree.hold_wakes();
        // Clipboard Android: en background el backend no es accesible (Android
        // 10+ deniega el clipboard). Se cierra el gate aunque el sistema no
        // haya entregado `Focused(false)`; al reanudar sólo un foco real lo
        // vuelve a abrir.
        #[cfg(target_os = "android")]
        self.apply_clipboard_lifecycle(ClipboardForegroundEvent::Suspended);
        // Un Back pulsado antes de salir no actúa al volver.
        #[cfg(target_os = "android")]
        self.back_presses.cancel_all();
        // Menú nativo Android: la sesión Java no sobrevive al background. Se
        // cancela la ruta W1 (hide) y el gate queda cerrado; el transporte se
        // conserva para la reanudación.
        #[cfg(target_os = "android")]
        self.cancel_android_action_mode();
        // macOS no recibe `Suspended` en el ciclo normal (la implementación
        // default era vacía), pero si un backend lo entregara se cancela la
        // ruta/popup y se CONSERVA el presenter para reutilizarlo al volver.
        #[cfg(target_os = "macos")]
        {
            let _ = self.cancel_mac_selection_menu();
        }
        // S0: el gesto táctil nuevo no sobrevive a la suspensión (NativeWindow
        // muerto): se cancela con `Cancelled` antes de soltar el renderer y
        // sin pedir redraw (no hay frame que pintar en background).
        let _ = self.input.cancel_touch_gestures(&mut self.tree);
        self.tree.stop_autoscroll_all();
        self.renderer = None;
        self.dirty = false;
        // F11: línea temporal de animación desde cero al reanudar (solo
        // afecta al camino con `on_frame`; sin handler no cambia nada).
        self.frame_last = None;
        // Android: las fases del IME pertenecen a la superficie/ventana que
        // muere en background. Se cancelan y el loop vuelve a `Wait`; al
        // reanudar, la política IME existente re-pide el teclado si el editor
        // sigue enfocado y `Resumed` rearma watchdog/obligación si procede.
        // Puente JNI: la sesión Java NO sobrevive al background — se termina
        // con `Suspended` y se oculta, pero el PUENTE SE CONSERVA (no
        // `destroy`: el `AndroidApp` y el router siguen vivos). `Resumed`
        // refresca la sesión con un id nuevo si el editor sigue enfocado.
        #[cfg(target_os = "android")]
        {
            if let Some(bridge) = self.android_ime.as_mut() {
                bridge.end_session(&mut self.tree, EndReason::Suspended);
                bridge.set_visible(false);
            }
            self.cancel_ime_probes("suspended");
            _event_loop.set_control_flow(ControlFlow::Wait);
        }
        // El desmontaje anterior cierra sesiones de edición y gestos: sus
        // callbacks pueden haber confirmado cambios.
        self.persist_teardown_changes("suspended");
    }

    /// El event loop se está cerrando (de forma irreversible): se retira el
    /// backend JNI del clipboard y se DESTRUYE el puente JNI del IME Android,
    /// ambos de forma explícita.
    ///
    /// `ApplicationHandler::exiting` corre en escritorio con `CloseRequested`,
    /// con un error fatal y con el apagado normal del loop. En Android, solo al
    /// recibir `Destroy`.
    ///
    /// Clipboard: se cierra el gate (`set_foreground(false)`) y se limpia el
    /// guard con `clear` (no llama a Java); el `Drop` repite el teardown de
    /// forma idempotente por si esta ruta no corre.
    ///
    /// El `Drop` del puente NO hace limpieza Java (puede ejecutarse con la
    /// Activity ya muerta): la integración debe llamar a
    /// `AndroidImeBridge::destroy`, que es idempotente y programa
    /// `endTextInput` + `enableTextInputBridge(0)` best-effort. Se cierra
    /// antes la sesión del árbol (`FocusLost`) para que el editor vea el fin
    /// de sesión si todavía estaba abierto.
    ///
    /// Es un no-op en desktop y también en Android sin puente (camino legacy).
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // En Android el loop solo termina por `Destroy`.
        #[cfg(target_os = "android")]
        {
            self.platform_back = None;
            self.insets_receiver = None;
            let requested = self.android_close.halted();
            if self.android_close.destroy_received() && requested {
                crate::system_bar::reset_requested();
            }
            eprintln!(
                "[android-close] gen={} destroy received ts_ms={}",
                self.android_generation,
                unix_millis(SystemTime::now())
            );
        }
        #[cfg(feature = "qa-fault-injection")]
        crate::qa_faults::panic_if(crate::qa_faults::Fault::PanicExiting);
        self.persist_for_lifecycle("exiting");
        eprintln!(
            "[R03-B7-LIFECYCLE] exiting ts_ms={}",
            unix_millis(SystemTime::now())
        );
        // R03 §10/I-31: cerrar la sesión de esta `App` una sola vez y quitarla
        // del árbol; `Drop` reutiliza el mismo camino idempotente.
        self.close_owned_task_session();
        // R03 §A.7: desligar el hub antes que cualquier otro teardown.
        // Idempotente con el `Drop`.
        if let Some(mut binding) = self.hub_binding.take() {
            binding.release();
        }
        // Intents: Java deja de enviar a esta generación y lo pendiente se
        // descarta. Idempotente con la cuarentena y el `Drop`.
        self.android_intents.shutdown();
        // Estado guardado: suelta el handler (y lo que retenga de la UI).
        self.saved_state.close();
        // macOS: retira el presenter nativo de selección y suelta el handle
        // (`hide`/cancelTracking best-effort). Idempotente con el `Drop`.
        #[cfg(target_os = "macos")]
        self.teardown_mac_selection_menu();
        // Clipboard Android: el cierre retira el backend de forma explícita
        // (gate cerrado + guard limpiado). Idempotente con el `Drop`.
        #[cfg(target_os = "android")]
        self.teardown_android_clipboard();
        // Menú nativo Android: cancela la sesión, retira el presenter W1 y
        // programa hide + enable(0). Idempotente con el `Drop`.
        #[cfg(target_os = "android")]
        self.teardown_android_action_mode();
        #[cfg(target_os = "android")]
        if let Some(mut bridge) = self.android_ime.take() {
            bridge.end_session(&mut self.tree, EndReason::FocusLost);
            bridge.destroy();
        }
        self.close_mounted_ui();
    }
}

/// Aplica una lectura física de insets al store.
///
/// La safe area se publica SIEMPRE (la lectura existe). El canal del teclado
/// sólo se toca si `reading.ime_bottom` es `Some`: `Some(0)` es una lectura
/// real de teclado cerrado y limpia el canal; `None` (error JNI/null) conserva
/// el valor previo del store. Devuelve `true` si cambió algún canal lógico.
///
/// Es una función pura (sin `App`/`Window`) para poder probar el contrato en
/// host. En builds no-Android sin tests se omite: el único caller de
/// producción es el poll Android.
#[cfg(any(target_os = "android", test))]
fn ingest_insets_reading(
    store: &SafeAreaStore,
    reading: crate::android_insets::InsetsReading,
    scale_factor: f32,
) -> bool {
    let before_safe = store.logical();
    let before_keyboard = store.keyboard_inset();
    store.set_physical(reading.safe_area, scale_factor);
    if let Some(ime_bottom) = reading.ime_bottom {
        store.set_keyboard_logical(crate::safe_area::scale_physical_inset(
            ime_bottom,
            scale_factor,
        ));
    }
    before_safe != store.logical() || before_keyboard != store.keyboard_inset()
}

/// Publica en el árbol la visibilidad del teclado de una lectura. `true` si
/// cambió [`WidgetTree::keyboard_visible`].
///
/// Sin foco de ventana no se toca: Android retira el teclado al pasar a segundo
/// plano, y eso no es un cierre del usuario. Una lectura sin visibilidad
/// (`None`: fallo de JNI o API &lt; 30) tampoco cambia nada.
#[cfg(any(target_os = "android", test))]
fn publish_keyboard_visible(
    tree: &mut WidgetTree,
    visible: Option<bool>,
    window_focused: bool,
) -> bool {
    window_focused && visible.is_some_and(|visible| tree.set_keyboard_visible_reported(visible))
}

/// [`publish_keyboard_visible`] y, si con ello cambió la intención del editor
/// enfocado, `applied` la sigue: Android ya cerró (o volvió a mostrar) el teclado
/// y no hay nada que pedirle. `true` si hace falta un frame.
///
/// Con `applied == false` la última orden fue ocultarlo: ese cierre es del motor
/// aunque la app ya lo haya pedido otra vez y el `show` salga en el próximo frame.
#[cfg(any(target_os = "android", test))]
fn publish_keyboard_reading(
    tree: &mut WidgetTree,
    applied: &mut bool,
    visible: Option<bool>,
    window_focused: bool,
) -> bool {
    if !*applied {
        tree.forget_keyboard_seen();
    }
    let before = should_allow_ime(tree.ime_active(), tree.focused());
    let changed = publish_keyboard_visible(tree, visible, window_focused);
    let wanted = should_allow_ime(tree.ime_active(), tree.focused());
    if wanted != before {
        *applied = wanted;
    }
    changed
}

/// Decisión al perder el foco de ventana en Android.
///
/// La pérdida de foco puede ser TRANSITORIA cuando hay puentes nativos
/// instalados: el IME puede ocultarse y el `Popup`/`ActionMode` puede
/// desprenderse sin que la sesión haya terminado. En ese caso no se destruye
/// la sesión Rust ni se ocultan visuales; además, una ruta de selección táctil
/// activa o un gesto en curso en el mismo árbol (pending D4 diferido o arrastre
/// de tirador) no se cancela. El cierre real llega por `Suspended`, `onPause` de
/// la Activity o un blur de árbol.
///
/// Sin el puente correspondiente se conserva el comportamiento clásico. El
/// constructor es puro y `cfg(any(target_os = "android", test))` para probar la
/// matriz en host.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FocusLossDecision {
    /// ¿Hay que terminar/ocultar la sesión IME en esta pérdida de foco?
    teardown_ime: bool,
    /// ¿Hay que cancelar los gestos táctiles (long press/drag) en curso?
    cancel_touch: bool,
}

#[cfg(any(target_os = "android", test))]
impl FocusLossDecision {
    /// Con puente IME la sesión se conserva. La captura táctil solo se conserva
    /// si hay puente de `ActionMode` Y una interacción de selección activa en
    /// ESTE árbol: una ruta nativa ya mostrada, un gesto diferido D4 con
    /// pending (`Started` con presenter aún no consumido por `Ended`) o un
    /// arrastre de tirador (`dragging`). En ese caso se omite la cancelación
    /// genérica de gestos para no destruir la selección en curso. Sin
    /// interacción activa, la cancelación de gestos (long press pendiente,
    /// fling, hover, pressed) se aplica con normalidad.
    fn for_bridges(
        ime_bridge: bool,
        action_mode_bridge: bool,
        selection_interaction_active: bool,
    ) -> Self {
        Self {
            teardown_ime: !ime_bridge,
            cancel_touch: !action_mode_bridge || !selection_interaction_active,
        }
    }
}

// A release immediately after an IME commit can be the only event Cocoa
// delivers for deleteBackward/deleteForward; never synthesize other keys.
fn recover_delete_press(
    after_commit: bool,
    synthetic: bool,
    state: winit::event::ElementState,
    key: &winit::keyboard::Key,
) -> bool {
    !synthetic
        && after_commit
        && state == winit::event::ElementState::Released
        && matches!(
            key,
            winit::keyboard::Key::Named(
                winit::keyboard::NamedKey::Backspace | winit::keyboard::NamedKey::Delete
            )
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EngineConfig;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    #[test]
    fn ime_commit_delete_release_recovery_and_enter_release() {
        use crate::config::ImeEvent;
        use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers};
        use crate::text_field::{TextField, TextFieldOpts};
        use winit::event::ElementState::{Pressed, Released};
        use winit::keyboard::{Key, NamedKey};
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let submits = Rc::new(Cell::new(0));
        let seen = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_| seen.set(seen.get() + 1))));
        tree.set_focus(Some(field.widget()));
        for event in [
            ImeEvent::Preedit {
                text: "´".into(),
                cursor: None,
            },
            ImeEvent::Preedit {
                text: "".into(),
                cursor: None,
            },
            ImeEvent::Commit("´".into()),
        ] {
            assert!(field.handle_ime_event(&mut tree, &event));
        }
        let backspace = Key::Named(NamedKey::Backspace);
        let key = KeyInfo {
            key: EngineKey::Backspace,
            text: None,
            modifiers: KeyModifiers::default(),
        };
        assert!(recover_delete_press(true, false, Released, &backspace));
        assert!(tree.invoke_on_key(field.widget(), &key));
        assert_eq!(field.text(), "");
        field.set_value(&mut tree, "ab");
        assert!(!recover_delete_press(true, false, Pressed, &backspace));
        assert!(tree.invoke_on_key(field.widget(), &key));
        assert!(!recover_delete_press(false, false, Released, &backspace));
        assert_eq!(field.text(), "a");
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("x".into())));
        assert!(!recover_delete_press(
            true,
            false,
            Released,
            &Key::Named(NamedKey::Enter)
        ));
        assert_eq!(submits.get(), 0);
    }

    #[cfg(not(target_os = "android"))]
    fn settle_ime_test_layout(tree: &mut WidgetTree, root: WidgetId, viewport: Size<f32>) {
        for _ in 0..4 {
            if !tree.needs_layout(viewport) {
                return;
            }
            assert!(tree.compute_layout(root, viewport));
            tree.run_post_layout_hooks();
        }
        assert!(!tree.needs_layout(viewport), "layout de prueba asentado");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn ime_cursor_rect_tracks_text_field_caret_in_window_coordinates() {
        use crate::text::TextStyle;
        use crate::text_field::{TextField, TextFieldOpts};
        use crate::tree::{Paint, WidgetTree};

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, crate::taffy::Style::default(), Paint::None);
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "nihongo");
        field.set_caret(&mut tree, 3);
        tree.set_focus(Some(field.widget()));

        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        settle_ime_test_layout(&mut tree, root, viewport);
        let rect = tree
            .ime_caret_rect(field.widget())
            .expect("caret con layout");
        let field_rect = tree.absolute_rect(field.widget()).expect("campo");
        let layout = tree.text_system_mut().layout_text(
            "nihongo",
            &TextStyle {
                font_size: 14.0,
                family: None,
                weight: None,
            },
            None,
        );
        let expected_x = (field_rect[0] + 10.0 + layout.caret_x(3)).floor();
        assert!(
            (rect[0] - expected_x).abs() < 0.1,
            "x lógico de ventana: rect={rect:?}, esperado={expected_x}"
        );
        assert_eq!(rect[2], 2.0, "ancho del caret");
        assert!(rect[3] > 0.0);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn ime_cursor_rect_includes_displaced_scroll_ancestor() {
        use crate::taffy::{Dimension, FlexDirection, Size as TaffySize, Style};
        use crate::text_field::{TextField, TextFieldOpts};
        use crate::tree::{Paint, WidgetTree};

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: TaffySize {
                    width: Dimension::length(200.0),
                    height: Dimension::length(100.0),
                },
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        let _spacer = tree.create_widget(
            Some(scroller),
            Style {
                size: TaffySize {
                    width: Dimension::length(200.0),
                    height: Dimension::length(120.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let field = TextField::new(&mut tree, scroller, TextFieldOpts::default());
        field.set_value(&mut tree, "nihongo");
        field.set_caret(&mut tree, 4);
        tree.set_focus(Some(field.widget()));

        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        settle_ime_test_layout(&mut tree, root, viewport);
        assert!(
            tree.scroll_max(scroller)[1] >= 24.0,
            "hay overflow vertical"
        );
        tree.set_scroll_offset(scroller, [0.0, 0.0]);
        let before = tree.ime_caret_rect(field.widget()).expect("caret");
        tree.set_scroll_offset(scroller, [0.0, 24.0]);
        let after = tree
            .ime_caret_rect(field.widget())
            .expect("caret desplazado");
        assert!(
            (before[1] - after[1] - 24.0).abs() < 0.1,
            "scroll del ancestro incluido: antes={before:?}, después={after:?}"
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn ime_cursor_rect_uses_text_area_second_line_caret() {
        use crate::text_area::{TextArea, TextAreaOpts};
        use crate::tree::{Paint, WidgetTree};

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, crate::taffy::Style::default(), Paint::None);
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 220.0,
                height: 120.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, "first\nsecond");
        tree.set_focus(Some(area.widget()));
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };

        area.set_caret(&mut tree, 2);
        settle_ime_test_layout(&mut tree, root, viewport);
        let first_line = tree.ime_caret_rect(area.widget()).expect("caret línea 1");
        area.set_caret(&mut tree, 8);
        settle_ime_test_layout(&mut tree, root, viewport);
        let second_line = tree.ime_caret_rect(area.widget()).expect("caret línea 2");
        assert!(
            second_line[1] > first_line[1] + 10.0,
            "el caret de la segunda línea debe bajar: primera={first_line:?}, segunda={second_line:?}"
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn ime_cursor_area_deduplicates_unchanged_rectangles_and_resets_on_blur() {
        let first = ImeCursorArea {
            position: [34.0, 18.0],
            size: [2.0, 16.0],
        };
        let moved = ImeCursorArea {
            position: [48.0, 18.0],
            ..first
        };
        let mut previous = None;
        assert_eq!(
            take_changed_ime_cursor_area(&mut previous, Some(first)),
            Some(first)
        );
        assert_eq!(
            take_changed_ime_cursor_area(&mut previous, Some(first)),
            None
        );
        assert_eq!(
            take_changed_ime_cursor_area(&mut previous, Some(moved)),
            Some(moved)
        );
        assert_eq!(take_changed_ime_cursor_area(&mut previous, None), None);
        assert_eq!(
            take_changed_ime_cursor_area(&mut previous, Some(moved)),
            Some(moved),
            "perder y recuperar foco permite volver a sincronizar"
        );
    }

    #[test]
    fn reduced_motion_env_override_wins_over_platform() {
        assert_eq!(resolve_reduced_motion(Some(false), Some(true)), Some(false));
        assert_eq!(resolve_reduced_motion(Some(true), Some(false)), Some(true));
        assert_eq!(resolve_reduced_motion(None, Some(true)), Some(true));
        assert_eq!(resolve_reduced_motion(None, None), None);
    }

    /// Snapshot determinista para probar el dispatch del observer sin GPU.
    fn sample_render_stats() -> crate::render_stats::RenderStats {
        crate::render_stats::RenderStats {
            atlas: crate::glyph_atlas::AtlasStats {
                entries: 2,
                layers: 1,
                full_drops: 0,
                clears: 0,
                evictions: 0,
                color_entries: 0,
                color_layers: 0,
                color_full_drops: 0,
                color_clears: 0,
                color_evictions: 0,
                mono_bytes: 512 * 512,
                color_bytes: 0,
                rasterizations: 1,
                hits: 0,
                misses: 1,
                oversized_drops: 0,
            },
            resources: crate::render_stats::GpuResourceStats {
                uploaded_textures: 1,
                total_bytes: 512,
                ..crate::render_stats::GpuResourceStats::default()
            },
            frame: crate::render_stats::FrameCounts {
                spans_total: 4,
                draw_calls: 2,
                ..crate::render_stats::FrameCounts::default()
            },
        }
    }

    #[test]
    fn change_1f_partial_drain_requests_next_cycle_only_with_pending() {
        assert!(
            !change_drain_requests_next_cycle(0, false),
            "cola vacía y árbol limpio: no se genera ningún update"
        );
        assert!(
            change_drain_requests_next_cycle(1, false),
            "queda cola: el event loop debe volver"
        );
    }

    #[test]
    fn change_1f_drain_tree_mutation_with_empty_queue_requests_next_cycle() {
        assert!(
            change_drain_requests_next_cycle(0, true),
            "el lote mutó layout/escena sin dejar cola: hace falta un frame de reconciliación"
        );
        assert!(change_drain_requests_next_cycle(1, true));
        assert!(!change_drain_requests_next_cycle(0, false));
    }

    #[test]
    fn earliest_deadline_picks_the_minimum_and_none_when_quiet() {
        let base = Instant::now();
        let ime = base + Duration::from_millis(250);
        let long_press = base + Duration::from_millis(500);
        let fling = base + Duration::from_millis(16);
        assert_eq!(
            earliest_deadline(None, None, None, None),
            None,
            "sin timers: Wait"
        );
        assert_eq!(
            earliest_deadline(Some(ime), None, None, None),
            Some(ime),
            "solo IME: su deadline"
        );
        assert_eq!(
            earliest_deadline(None, Some(long_press), None, None),
            Some(long_press),
            "solo long press: su deadline"
        );
        assert_eq!(
            earliest_deadline(None, None, Some(fling), None),
            Some(fling),
            "solo fling: su deadline"
        );
        assert_eq!(
            earliest_deadline(Some(ime), Some(long_press), Some(fling), None),
            Some(fling),
            "con tres timers gana el fling (más temprano)"
        );
        assert_eq!(
            earliest_deadline(Some(long_press), Some(ime), None, None),
            Some(ime),
            "el orden de argumentos no altera el mínimo"
        );
    }

    #[test]
    fn earliest_deadline_includes_autoscroll() {
        let base = Instant::now();
        let autoscroll = base + Duration::from_millis(16);
        let fling = base + Duration::from_millis(32);
        assert_eq!(
            earliest_deadline(None, None, Some(fling), Some(autoscroll)),
            Some(autoscroll),
            "autoscroll más temprano que el fling"
        );
        assert_eq!(
            earliest_deadline(None, None, None, Some(autoscroll)),
            Some(autoscroll),
            "solo autoscroll"
        );
        assert_eq!(
            earliest_deadline(Some(autoscroll), Some(fling), None, None),
            Some(autoscroll),
            "autoscroll en cualquier posición del orden"
        );
    }

    #[test]
    fn focus_loss_decision_maps_bridge_combinations() {
        let both_active = FocusLossDecision::for_bridges(true, true, true);
        assert!(
            !both_active.teardown_ime && !both_active.cancel_touch,
            "ambos puentes + interacción activa: pérdida transitoria sin teardown ni cancelación"
        );

        let both_inactive = FocusLossDecision::for_bridges(true, true, false);
        assert!(
            !both_inactive.teardown_ime && both_inactive.cancel_touch,
            "ambos puentes sin interacción activa: se cancelan los gestos normales"
        );

        let none = FocusLossDecision::for_bridges(false, false, false);
        assert!(
            none.teardown_ime && none.cancel_touch,
            "sin puentes: comportamiento clásico completo"
        );

        let ime_only = FocusLossDecision::for_bridges(true, false, false);
        assert!(
            !ime_only.teardown_ime && ime_only.cancel_touch,
            "solo IME: se conserva la sesión, se cancelan los gestos"
        );

        let action_mode_with_interaction = FocusLossDecision::for_bridges(false, true, true);
        assert!(
            action_mode_with_interaction.teardown_ime && !action_mode_with_interaction.cancel_touch,
            "solo ActionMode + interacción activa: se cierra el IME, la selección se conserva"
        );

        let action_mode_without_interaction = FocusLossDecision::for_bridges(false, true, false);
        assert!(
            action_mode_without_interaction.teardown_ime
                && action_mode_without_interaction.cancel_touch,
            "solo ActionMode sin interacción: no hay selección que conservar, se cancelan los gestos"
        );
    }

    /// D4: un `Started` diferido (pending instalado, sin ActionMode todavía)
    /// cuenta como interacción para la pérdida transitoria de foco Android.
    #[test]
    fn focus_loss_decision_accepts_pending_gesture_as_interaction() {
        use std::cell::RefCell;

        use crate::text_selection::{
            PendingLongPress, PendingLongPressBranch, TouchSelection,
            register_pending_selection_gesture, selection_gesture_pending, selection_route_active,
        };
        use crate::tree::Paint;

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), Paint::None);
        let owner = tree.create_widget(Some(root), taffy::Style::default(), Paint::None);
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner), "gesto de prueba");
        state.borrow_mut().set_pending_long_press(PendingLongPress {
            start_position: [4.0, 8.0],
            ime_intent: Some(None),
            branch: PendingLongPressBranch::Word,
        });
        register_pending_selection_gesture(&tree, owner, &state);

        assert!(
            selection_gesture_pending(&tree),
            "el pending diferido está registrado"
        );
        let interaction = selection_route_active(&tree) || selection_gesture_pending(&tree);
        assert!(
            interaction,
            "sin ruta nativa, el pending hace true la interacción"
        );
        let decision = FocusLossDecision::for_bridges(true, true, interaction);
        assert!(
            !decision.teardown_ime && !decision.cancel_touch,
            "con puentes y pending no se cancela el gesto táctil"
        );
    }

    /// Un arrastre de tirador en curso también cuenta como interacción para la
    /// pérdida transitoria de foco: el registro se instala en `Started` y se
    /// retira en `Ended`/`Cancelled`.
    #[test]
    fn focus_loss_decision_accepts_handle_drag_as_interaction() {
        use std::cell::RefCell;

        use crate::text_selection::{
            HandleKind, TouchSelection, register_pending_selection_gesture,
            selection_gesture_pending, selection_route_active,
        };
        use crate::tree::Paint;

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), Paint::None);
        let owner = tree.create_widget(Some(root), taffy::Style::default(), Paint::None);
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner), "gesto de prueba");
        state.borrow_mut().set_dragging(Some(HandleKind::End));
        register_pending_selection_gesture(&tree, owner, &state);

        assert!(
            selection_gesture_pending(&tree),
            "el arrastre registrado protege la interacción"
        );
        let interaction = selection_route_active(&tree) || selection_gesture_pending(&tree);
        assert!(interaction, "un drag hace true la interacción");
        let decision = FocusLossDecision::for_bridges(true, true, interaction);
        assert!(
            !decision.teardown_ime && !decision.cancel_touch,
            "con puentes y drag no se cancela el gesto táctil"
        );
    }

    /// App con hub propio, un Store persistido en memoria y otro derivado de él
    /// por una suscripción reactiva.
    struct PersistedApp {
        app: App,
        store: crate::state::Store<u32>,
        saved: Arc<std::sync::Mutex<Vec<(&'static str, u32)>>>,
        handles: [crate::state::PersistHandle; 2],
        _derive: crate::state::Subscription,
    }

    fn persisted_app() -> PersistedApp {
        use crate::state::{PersistCodec, Store, persist};
        let hub = Arc::new(crate::state::runtime::ReactiveHub::new());
        let mut app = App::new(EngineConfig::default());
        app.state = StateRuntime::with_hub(Arc::clone(&hub));
        let store = Store::new_in(10, Arc::clone(&hub));
        let derived = Store::new_in(0, hub);
        let target = derived.clone();
        let derive = store.signal().subscribe(move |value| {
            let next = value * 2;
            target.dispatch(move |v| *v = next);
        });
        let saved = Arc::new(std::sync::Mutex::new(Vec::new()));
        let codec = |name: &'static str| {
            let saved = Arc::clone(&saved);
            PersistCodec {
                load: Box::new(|| None),
                save: Box::new(move |value: &u32| saved.lock().unwrap().push((name, *value))),
            }
        };
        let handles = [
            persist(&store, codec("base")),
            persist(&derived, codec("derivado")),
        ];
        PersistedApp {
            app,
            store,
            saved,
            handles,
            _derive: derive,
        }
    }

    /// Camino de `suspended`: un cambio sin drenar queda guardado, junto con el
    /// que produce su propagación reactiva.
    #[test]
    fn change_right_before_suspension_is_saved() {
        let mut fixture = persisted_app();
        fixture.store.dispatch(|v| *v = 42);
        assert!(fixture.app.state.has_pending());

        fixture.app.persist_for_lifecycle("suspended");

        let mut saved = fixture.saved.lock().unwrap().clone();
        saved.sort_unstable();
        saved.dedup();
        assert_eq!(saved, [("base", 42), ("derivado", 84)]);
        assert!(!fixture.app.state.has_pending());
        fixture.handles.iter_mut().for_each(|h| _ = h.detach());
    }

    /// Camino de `exiting`: también cubre lo que confirma el desmontaje, y una
    /// segunda pasada sin cambios no vuelve a escribir.
    #[test]
    fn changes_right_before_and_during_exit_are_saved() {
        let mut fixture = persisted_app();
        fixture.store.dispatch(|v| *v = 1);
        fixture.app.persist_for_lifecycle("exiting");
        fixture.store.dispatch(|v| *v = 2);
        fixture.app.persist_teardown_changes("exiting");
        let saved = fixture.saved.lock().unwrap().clone();
        assert!(saved.contains(&("base", 1)));
        assert!(saved.contains(&("base", 2)) && saved.contains(&("derivado", 4)));

        fixture.app.persist_teardown_changes("exiting");
        assert_eq!(*fixture.saved.lock().unwrap(), saved);
        fixture.handles.iter_mut().for_each(|h| _ = h.detach());
    }

    /// El cierre también guarda lo de pantallas ya desmontadas, con sus Stores
    /// destruidos, y lo que confirmaron sin drenar.
    #[test]
    fn exit_saves_changes_from_screens_already_dismounted() {
        let mut fixture = persisted_app();
        fixture.store.dispatch(|v| *v = 42);
        fixture
            .handles
            .iter_mut()
            .for_each(|handle| assert!(handle.detach_and_save()));
        let weak = fixture.store.signal().downgrade();
        drop(fixture.store);
        assert!(weak.upgrade().is_none());
        fixture.app.persist_for_lifecycle("exiting");
        assert_eq!(*fixture.saved.lock().unwrap(), [("base", 42)]);
        assert!(crate::state::persistence::flush_status().is_completed());
    }

    #[test]
    fn begin_frame_attempt_resets_timings_and_validity() {
        let mut app = App::new(EngineConfig::default());
        app.attempt_timings.layout = Duration::from_millis(4);
        app.attempt_timings.scene = Duration::from_millis(2);
        app.attempt_timings.pack = Duration::from_millis(1);
        app.attempt_timings.submit = Duration::from_millis(1);
        app.frame_attempt_valid = true;

        app.begin_frame_attempt();

        assert_eq!(app.attempt_timings, FrameTimings::default());
        assert!(
            !app.frame_attempt_valid,
            "un intento nuevo no hereda la validez del anterior"
        );
    }

    #[test]
    fn observer_timings_are_gated_off_without_observer() {
        let app = App::new(EngineConfig::default());
        assert!(!app.timings_active(), "run clásico no activa timings");
        assert!(
            timing_start(app.timings_active()).is_none(),
            "sin observer no se toma ningún Instant"
        );
        assert!(app.frame_observer.is_none());
    }

    #[test]
    fn app_new_with_options_gates_observer_and_installs_semantics_identity() {
        // Sin opciones: mismo coste/flujo que `App::new` clásico.
        let app = App::new_with_options(EngineConfig::default(), RuntimeOptions::default());
        assert!(!app.timings_active(), "sin observer no hay timings");
        assert!(app.frame_observer.is_none());
        #[cfg(target_os = "macos")]
        assert!(
            app.semantics_handle.is_none(),
            "sin handle no se instala semántica"
        );

        // El observer de RuntimeOptions activa exactamente el mismo gating F02.
        let app = App::new_with_options(
            EngineConfig::default(),
            RuntimeOptions::default().with_observer(Box::new(|_report| {})),
        );
        assert!(
            app.timings_active(),
            "el observer de opciones activa timings"
        );

        // El handle semántico se instala como el MISMO store compartido.
        let handle = crate::semantics::SemanticsHandle::new();
        let app = App::new_with_options(
            EngineConfig::default(),
            RuntimeOptions::default().with_semantics(handle.clone()),
        );
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        handle.with_store_mut(|store| {
            store.set_semantic(
                root,
                crate::semantics::SemanticInfo::new(crate::semantics::SemanticRole::Button, "Opt"),
            );
        });
        #[cfg(target_os = "macos")]
        {
            let installed = app
                .semantics_handle
                .as_ref()
                .expect("el handle debe vivir en App");
            assert_eq!(
                installed
                    .with_store(|store| store.semantic(root).map(|info| info.label.clone()))
                    .as_deref(),
                Some("Opt"),
                "App guarda la MISMA identidad de store (no una copia)"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = &app;
            assert!(
                handle.with_store(|store| store.semantic(root).is_some()),
                "el handle del llamador conserva su store aunque el host no lo consuma"
            );
        }
    }

    #[test]
    fn app_with_observer_dispatches_one_copy_report() {
        let calls = Rc::new(Cell::new(0u32));
        let last = Rc::new(Cell::new(None::<FrameReport>));
        let calls_for_observer = Rc::clone(&calls);
        let last_for_observer = Rc::clone(&last);

        let mut app = App::new_with_observer(
            EngineConfig::default(),
            Some(Box::new(move |report| {
                calls_for_observer.set(calls_for_observer.get() + 1);
                last_for_observer.set(Some(report));
            })),
        );
        assert!(app.timings_active(), "el observer activa los timings");
        assert!(timing_start(app.timings_active()).is_some());

        app.attempt_timings = FrameTimings {
            layout: Duration::from_micros(11),
            scene: Duration::from_micros(22),
            pack: Duration::from_micros(33),
            submit: Duration::from_micros(44),
        };
        let stats = sample_render_stats();
        app.emit_frame_report(false, stats);

        assert_eq!(calls.get(), 1, "un intento = un reporte");
        let report = last.get().expect("el observer debe recibir el reporte");
        assert!(
            !report.presented,
            "un frame saltado reporta presented=false"
        );
        // Semántica stale: `stats.frame` es el último envío, no el intento.
        assert_eq!(report.stats, stats);
        assert_eq!(report.stats.frame.draw_calls, 2);
        assert_eq!(report.timings, app.attempt_timings);

        // `FrameReport` es Copy: duplicarlo no mueve ni invalida el original.
        let copy = report;
        assert_eq!(copy, report);
    }

    #[test]
    fn emit_without_observer_is_a_noop() {
        let mut app = App::new(EngineConfig::default());
        app.attempt_timings.layout = Duration::from_millis(9);
        app.emit_frame_report(true, sample_render_stats());
        assert!(app.frame_observer.is_none());
        assert_eq!(app.attempt_timings.layout, Duration::from_millis(9));
    }

    /// App con la ventana pendiente de mostrar, como la deja `resumed`.
    fn app_pending_show() -> App {
        let mut app = App::new(EngineConfig::default());
        app.pending_show = Some(FIRST_SHOW_MAX_ATTEMPTS);
        app
    }

    #[test]
    fn first_present_reveals_exactly_once() {
        let mut app = app_pending_show();
        // El primer present confirmado revela la ventana (ventana ya pintada).
        assert!(
            app.advance_first_show(true),
            "el primer present debe revelar la ventana"
        );
        assert!(
            app.pending_show.is_none(),
            "el flag debe apagarse al revelar"
        );
        // Y nunca vuelve a revelar: `set_visible(true)` se llama UNA sola vez.
        assert!(!app.advance_first_show(true));
        assert!(!app.advance_first_show(false));
        assert!(app.pending_show.is_none());
    }

    #[test]
    fn skipped_first_frames_retry_bounded_and_then_reveal() {
        let mut app = app_pending_show();
        // Frames saltados (superficie sin textura con la ventana oculta):
        // cada uno consume un intento y re-marca dirty para reintentar.
        for _ in 0..FIRST_SHOW_MAX_ATTEMPTS - 1 {
            assert!(
                !app.advance_first_show(false),
                "un frame saltado con intentos restantes no debe revelar"
            );
            assert!(app.dirty, "cada reintento debe re-marcar dirty");
            app.dirty = false;
        }
        // Último intento sin present: fallback de seguridad, se revela.
        assert!(
            app.advance_first_show(false),
            "agotados los intentos debe revelar (fallback)"
        );
        assert!(app.pending_show.is_none());
    }

    #[test]
    fn skipped_frame_after_reveal_never_retries() {
        // Estado estacionario (ventana ya mostrada): un frame saltado es
        // coyuntural y no debe re-marcar dirty (CPU ~0% con la ventana quieta).
        let mut app = App::new(EngineConfig::default());
        assert!(!app.advance_first_show(false));
        assert!(!app.advance_first_show(true));
        assert!(!app.dirty, "fuera del arranque no debe re-marcar dirty");
        assert!(app.pending_show.is_none());
    }

    // ---- F11: matemática de FrameInfo (CPU, sin ventana) ----------------

    /// Viewport lógica sintética para los tests de `frame_info`: la fn es
    /// pura y solo la transfiere al campo `viewport` (F14a).
    const TEST_VIEWPORT: [f32; 2] = [1024.0, 640.0];

    /// Insets de safe area sintéticos para los tests de `frame_info`
    /// (F14b): se transfieren tal cual al campo `safe_area`.
    const TEST_SAFE_AREA: [f32; 4] = [8.0, 24.0, 8.0, 16.0];

    /// Altura sintética del teclado virtual (px lógicos) para los tests de
    /// `frame_info`: canal independiente de la safe area.
    const TEST_KEYBOARD: f32 = 312.0;

    /// IME físico/lógico sintético para el ingest: 710 px físicos a scale 2.0
    /// = 355 px lógicos (caso conocido del probe).
    const TEST_IME_PHYSICAL: u32 = 710;
    const TEST_IME_LOGICAL: f32 = 355.0;

    #[test]
    fn frame_info_first_frame_reports_zero_dt() {
        // Primer frame (last = None): dt 0.0 según el contrato de F11.
        let start = Instant::now();
        let info = frame_info(
            None,
            start,
            start,
            0,
            TEST_VIEWPORT,
            TEST_SAFE_AREA,
            TEST_KEYBOARD,
        );
        assert_eq!(info.dt, 0.0, "sin frame previo dt debe ser 0.0");
        assert_eq!(info.elapsed, 0.0, "mismo instante: elapsed = 0.0");
        assert_eq!(info.frame, 0, "el primer frame reporta 0");
        assert_eq!(
            info.viewport, TEST_VIEWPORT,
            "la viewport se transfiere tal cual"
        );
        assert_eq!(
            info.safe_area, TEST_SAFE_AREA,
            "los insets de safe area se transfieren tal cual"
        );
        assert_eq!(
            info.keyboard_inset, TEST_KEYBOARD,
            "el teclado virtual se transfiere en su campo independiente"
        );
    }

    #[test]
    fn frame_info_same_instant_dt_is_zero() {
        // La firma usa `Instant` reales (no sintetizables): con last == now
        // la resta es exactamente cero.
        let start = Instant::now();
        let info = frame_info(
            Some(start),
            start,
            start,
            7,
            TEST_VIEWPORT,
            TEST_SAFE_AREA,
            TEST_KEYBOARD,
        );
        assert_eq!(info.dt, 0.0);
        assert_eq!(info.frame, 7, "el contador se reporta sin incrementar");
    }

    #[test]
    fn frame_info_dt_matches_short_sleep() {
        let start = Instant::now();
        let last = Instant::now();
        std::thread::sleep(Duration::from_millis(10));
        let now = Instant::now();
        let info = frame_info(
            Some(last),
            start,
            now,
            1,
            TEST_VIEWPORT,
            TEST_SAFE_AREA,
            TEST_KEYBOARD,
        );
        assert!(
            (0.005..=0.2).contains(&info.dt),
            "dt debe aproximarse al sleep de 10 ms (fue {})",
            info.dt
        );
        assert!(
            info.elapsed >= info.dt,
            "elapsed (desde el arranque) no puede ser menor que dt"
        );
    }

    #[test]
    fn frame_count_is_reported_by_frame_info_and_advanced_by_caller() {
        // El incremento lo hace el caller (`App::run_frame_handler`);
        // `frame_info` solo reporta el contador recibido.
        let start = Instant::now();
        let mut count = 0u64;
        for _ in 0..3 {
            let info = frame_info(
                Some(start),
                start,
                Instant::now(),
                count,
                TEST_VIEWPORT,
                TEST_SAFE_AREA,
                TEST_KEYBOARD,
            );
            assert_eq!(info.frame, count);
            count += 1;
        }
        assert_eq!(count, 3);
    }

    #[test]
    fn keyboard_inset_does_not_leak_into_safe_area() {
        // El teclado va en su canal del store: abrirlo NO mueve safe_area.
        let store = SafeAreaStore::new();
        store.set_physical([8, 24, 8, 16], 2.0);
        let safe_before = store.logical();
        store.set_keyboard_logical(TEST_KEYBOARD / 2.0);
        assert_eq!(
            store.logical(),
            safe_before,
            "el teclado no altera la safe area del frame"
        );
        assert_eq!(
            store.keyboard_inset(),
            TEST_KEYBOARD / 2.0,
            "el teclado se publica en su canal independiente"
        );
    }

    #[test]
    fn ingest_insets_some_ime_publica_safe_area_y_teclado() {
        let store = SafeAreaStore::new();
        let reading = crate::android_insets::InsetsReading {
            safe_area: [10, 20, 30, 40],
            ime_bottom: Some(TEST_IME_PHYSICAL),
        };
        assert!(
            ingest_insets_reading(&store, reading, 2.0),
            "la primera lectura cambia ambos canales"
        );
        assert_eq!(store.logical(), [5.0, 10.0, 15.0, 20.0]);
        assert_eq!(
            store.keyboard_inset(),
            TEST_IME_LOGICAL,
            "Some(px) publica el IME escalado"
        );
    }

    #[test]
    fn ingest_insets_none_ime_conserva_el_teclado_previo() {
        let store = SafeAreaStore::new();
        store.set_physical([8, 24, 8, 16], 2.0);
        store.set_keyboard_logical(TEST_IME_LOGICAL);
        let reading = crate::android_insets::InsetsReading {
            safe_area: [2, 4, 6, 8],
            ime_bottom: None,
        };
        assert!(
            ingest_insets_reading(&store, reading, 2.0),
            "la safe area válida sí se actualiza aunque el IME sea None"
        );
        assert_eq!(
            store.logical(),
            [1.0, 2.0, 3.0, 4.0],
            "None no impide publicar la safe area"
        );
        assert_eq!(
            store.keyboard_inset(),
            TEST_IME_LOGICAL,
            "None conserva el teclado previo (no lo convierte en 0)"
        );
    }

    #[test]
    fn ingest_insets_none_sin_cambios_no_repinta() {
        let store = SafeAreaStore::new();
        store.set_physical([8, 24, 8, 16], 2.0);
        store.set_keyboard_logical(TEST_IME_LOGICAL);
        let reading = crate::android_insets::InsetsReading {
            safe_area: [8, 24, 8, 16],
            ime_bottom: None,
        };
        assert!(
            !ingest_insets_reading(&store, reading, 2.0),
            "None sin cambios no debe marcar redraw"
        );
        assert_eq!(
            store.keyboard_inset(),
            TEST_IME_LOGICAL,
            "el canal previo sigue protegido"
        );
    }

    #[test]
    fn ingest_insets_some_zero_limpia_el_teclado() {
        let store = SafeAreaStore::new();
        store.set_physical([8, 24, 8, 16], 2.0);
        store.set_keyboard_logical(TEST_IME_LOGICAL);
        let reading = crate::android_insets::InsetsReading {
            safe_area: [8, 24, 8, 16],
            ime_bottom: Some(0),
        };
        assert!(
            ingest_insets_reading(&store, reading, 2.0),
            "Some(0) es una lectura real y cambia el teclado"
        );
        assert_eq!(store.logical(), [4.0, 12.0, 4.0, 8.0]);
        assert_eq!(
            store.keyboard_inset(),
            0.0,
            "Some(0) limpia el canal (no conserva 355)"
        );
    }

    // ---- IME: política pura de visibilidad del teclado ------------------

    #[test]
    fn should_allow_ime_without_a_widget_is_always_false() {
        // `WidgetId` no tiene constructor público fuera del árbol (handle
        // opaco): los ids reales se obtienen de un `WidgetTree` en el test
        // siguiente. Aquí cubrimos el caso "nadie pide IME", que no necesita
        // id: el teclado nunca se muestra, haya o no foco.
        assert!(!should_allow_ime(None, None));
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        assert!(
            !should_allow_ime(None, Some(root)),
            "sin widget que pida IME, el foco por sí solo no abre el teclado"
        );
    }

    #[test]
    fn should_allow_ime_tracks_focus_and_moves() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        let field = tree.create_widget(
            Some(root),
            taffy::Style::default(),
            crate::tree::Paint::None,
        );
        tree.set_focusable(root, true);
        tree.set_focusable(field, true);

        // El campo pide el IME y tiene el foco: teclado ON.
        tree.set_ime_active(field, true);
        tree.set_focus(Some(field));
        assert!(should_allow_ime(tree.ime_active(), tree.focused()));

        // El foco se mueve a otro widget mientras el flag sigue puesto: OFF
        // (el teclado se oculta aunque el control no haya limpiado su flag).
        tree.set_focus(Some(root));
        assert!(
            !should_allow_ime(tree.ime_active(), tree.focused()),
            "el teclado se oculta si el foco deja el widget que lo pidió"
        );

        // Cerrar el foco del todo: OFF.
        tree.set_focus(None);
        assert!(!should_allow_ime(tree.ime_active(), tree.focused()));

        // Volver a enfocar el campo que pide el IME: ON otra vez.
        tree.set_focus(Some(field));
        assert!(should_allow_ime(tree.ime_active(), tree.focused()));

        // Y si el campo retira su petición (blur), OFF aunque tenga foco.
        tree.set_ime_active(field, false);
        assert!(!should_allow_ime(tree.ime_active(), tree.focused()));
    }

    #[test]
    fn ime_sync_plan_reapplies_once_per_request_and_consumes_false() {
        let focused = true;
        // Arranque quieto: nadie pidió nada y no hay transición.
        let plan = ime_sync_plan(false, false, 0, 0, focused);
        assert!(!plan.apply);
        assert_eq!(plan.seen, 0);

        // Transición off→on: se aplica aunque el serial no haya cambiado.
        let plan = ime_sync_plan(true, false, 0, 0, focused);
        assert!(plan.apply, "la transición a on debe abrir");
        assert_eq!(plan.seen, 0);

        // Frames quietos con el teclado ya aplicado: sin llamadas a winit.
        let plan = ime_sync_plan(true, true, 7, 7, focused);
        assert!(!plan.apply, "el mismo estado no se re-aplica por frame");
        assert_eq!(plan.seen, 7);

        // Nueva petición (toque en el mismo editor) con allow ya true: UNA
        // re-aplicación y el serial queda consumido.
        let plan = ime_sync_plan(true, true, 8, 7, focused);
        assert!(plan.apply, "un serial nuevo reaplica set_ime_allowed(true)");
        assert_eq!(plan.seen, 8);
        let plan = ime_sync_plan(true, true, 8, 8, focused);
        assert!(!plan.apply, "la petición ya consumida no repite la llamada");

        // Transición on→off: se aplica siempre (ocultar), incluso sin foco.
        let plan = ime_sync_plan(false, true, 8, 8, focused);
        assert!(plan.apply);
        assert_eq!(plan.seen, 8);
        assert!(
            ime_sync_plan(false, true, 8, 8, false).apply,
            "ocultar no depende del foco de ventana"
        );

        // `allow == false` con serial nuevo: NO se aplica, pero se consume
        // para que no reabra el teclado en un frame futuro sin un toque.
        let plan = ime_sync_plan(false, false, 9, 8, focused);
        assert!(!plan.apply);
        assert_eq!(plan.seen, 9, "el serial pendiente se consume igual");

        // Abrir exige foco REAL de ventana: con `applied == false` y el serial
        // ya consumido, sin foco no se abre.
        let plan = ime_sync_plan(true, false, 9, 9, false);
        assert!(!plan.apply, "sin foco de ventana no se abre el IME");
        assert_eq!(plan.seen, 9);
    }

    /// Secuencia de "atrás" en plataformas que SÍ emiten `Ime::Disabled` (el
    /// motor la conserva como contrato): el click avanza el serial y deja la
    /// petición PENDIENTE (no se ejecuta sync); `Ime::Disabled` la cancela
    /// consumiendo el serial sin tocar `applied`; sólo un toque nuevo reaplica.
    /// En la configuración Android observada (winit 0.30.13, NativeActivity sin
    /// glue Java) ese evento no llega: el cierre por "atrás" lo publica el
    /// watchdog como `keyboard_inset = 0` (ver `ImeProbeState`), sin tocar
    /// estado ni serial.
    #[test]
    fn ime_pending_request_is_cancelled_by_disabled_without_reopening() {
        let allow = true;
        let applied = true; // el teclado ya estaba abierto; Disabled no lo cambia
        let seen_before = 3u64;

        // Click: el serial avanza a 4 y NO se ejecuta `sync_ime_state`. El
        // plan previo confirma por qué era peligroso: sin Disabled habría
        // reaplicado `true`, pero NO se aplica/consume aquí.
        let pending = seen_before + 1;
        let plan = ime_sync_plan(allow, applied, pending, seen_before, true);
        assert!(
            plan.apply,
            "el click reaplicaría true si no llegara Disabled"
        );
        assert_eq!(plan.seen, pending, "el plan consumiría el serial pendiente");

        // `Ime::Disabled` llega antes del frame: consume el serial pendiente y
        // deja `applied` intacto (no se fuerza `false`).
        let seen_after_disabled = pending;
        let plan = ime_sync_plan(allow, applied, pending, seen_after_disabled, true);
        assert!(!plan.apply, "Disabled no reabre sin un toque nuevo");
        assert_eq!(plan.seen, pending, "el serial pendiente queda consumido");
        // Otro frame quieto tampoco reabre.
        assert!(!ime_sync_plan(allow, applied, pending, seen_after_disabled, true).apply);

        // Un toque nuevo avanza el serial: se vuelve a pedir true UNA vez.
        let new_request = pending + 1;
        let plan = ime_sync_plan(allow, applied, new_request, seen_after_disabled, true);
        assert!(plan.apply, "un toque nuevo sí reabre (best effort)");
        assert_eq!(plan.seen, new_request);
        // Tras aplicar true y consumir el nuevo serial, el frame siguiente
        // queda quieto.
        let applied_after_open = allow;
        assert!(!ime_sync_plan(allow, applied_after_open, new_request, plan.seen, true).apply);
    }

    /// `Focused(false)` con click pendiente: consume el serial y oculta
    /// (`applied = false`). Consumir el serial SOLO no evita la reapertura,
    /// porque la transición `applied == false → allow == true` sigue viva; el
    /// gate de foco real de ventana es el que impide abrir mientras la ventana
    /// está sin foco. Al recuperar el foco se conserva la política existente.
    #[test]
    fn ime_pending_request_is_not_reopened_while_window_unfocused() {
        let allow = true;
        let request = 7;
        let seen = request; // el handler de Focused(false) lo consumió
        let applied = false; // ... y ocultó el teclado

        // Primer sync tras perder el foco: no abre.
        let plan = ime_sync_plan(allow, applied, request, seen, false);
        assert!(!plan.apply, "sin foco de ventana no se abre");
        assert_eq!(plan.seen, request);

        // Ni en frames posteriores (el serial consumido no es la única razón:
        // `allow != applied` sigue siendo true).
        assert!(!ime_sync_plan(allow, applied, request, seen, false).apply);

        // Con foco de ventana, la MISMA transición sí aplica: es la política
        // de recuperación de foco existente, no una petición fantasma.
        let plan = ime_sync_plan(allow, applied, request, seen, true);
        assert!(plan.apply, "recuperar foco reaplica la política existente");
        let applied = allow;
        assert!(!ime_sync_plan(allow, applied, request, plan.seen, true).apply);
    }

    // ---- IME Android: acción del puente JNI (política pura) --------------

    #[test]
    fn ime_bridge_action_quiet_frames_do_nothing() {
        // Sin transición ni re-petición no se toca visibilidad ni sesión.
        let plan = ime_sync_plan(false, false, 0, 0, true);
        assert_eq!(
            ime_bridge_action(plan, false, false, false),
            ImeBridgeAction::None
        );
        let plan = ime_sync_plan(true, true, 4, 4, true);
        assert_eq!(
            ime_bridge_action(plan, true, false, true),
            ImeBridgeAction::None
        );
    }

    #[test]
    fn ime_bridge_action_hides_without_refresh() {
        // Transición on→off: ocultar; la sesión Java se conserva para un
        // toque posterior (no se refresca al ocultar).
        let plan = ime_sync_plan(false, true, 3, 3, true);
        assert_eq!(
            ime_bridge_action(plan, false, false, true),
            ImeBridgeAction::SetVisible {
                visible: false,
                refresh: false
            }
        );
        // Ni siquiera una re-petición pendiente refresca un hide.
        let plan = ime_sync_plan(false, true, 5, 4, true);
        assert_eq!(
            ime_bridge_action(plan, false, true, true),
            ImeBridgeAction::SetVisible {
                visible: false,
                refresh: false
            }
        );
    }

    #[test]
    fn ime_bridge_action_reopens_closed_session_after_focus_gain() {
        // Si la sesión quedó cerrada (p. ej. por `Suspended`) y `applied =
        // false`; al volver el foco, `allow == true` y `has_focus == true`
        // piden show + refresh (Begin nuevo) porque no hay sesión viva.
        let plan = ime_sync_plan(true, false, 2, 2, true);
        assert_eq!(
            ime_bridge_action(plan, true, false, false),
            ImeBridgeAction::SetVisible {
                visible: true,
                refresh: true
            }
        );
        // Con la sesión viva la misma transición sólo pide visibilidad: no se
        // recrea la sesión por frame.
        assert_eq!(
            ime_bridge_action(plan, true, false, true),
            ImeBridgeAction::SetVisible {
                visible: true,
                refresh: false
            }
        );
    }

    #[test]
    fn ime_bridge_action_refreshes_once_per_new_request() {
        // Toque en el editor ya enfocado: el serial avanza y el sistema pudo
        // ocultar el teclado sin avisar → Begin nuevo + show.
        let plan = ime_sync_plan(true, true, 8, 7, true);
        assert_eq!(
            ime_bridge_action(plan, true, true, true),
            ImeBridgeAction::SetVisible {
                visible: true,
                refresh: true
            }
        );
        // El frame siguiente (serial ya consumido) queda quieto: sin churn.
        let plan = ime_sync_plan(true, true, 8, 8, true);
        assert_eq!(
            ime_bridge_action(plan, true, false, true),
            ImeBridgeAction::None
        );
    }

    #[test]
    fn ime_bridge_action_never_opens_without_window_focus() {
        // Abrir exige foco REAL de ventana: el plan no aplica y el puente no
        // recibe ni visibilidad ni refresh (evita el teclado espontáneo).
        let plan = ime_sync_plan(true, false, 1, 1, false);
        assert_eq!(
            ime_bridge_action(plan, true, false, false),
            ImeBridgeAction::None
        );
        let plan = ime_sync_plan(true, true, 2, 1, false);
        assert_eq!(
            ime_bridge_action(plan, true, true, true),
            ImeBridgeAction::None
        );
    }

    /// Regresión de la revisión de wiring (MEDIO en `resumed`): allí el espejo
    /// queda `applied = false` con el serial consumido, y la apertura la decide
    /// el PRIMER `sync_ime_state` (no un `set_visible(true)` manual que deje el
    /// espejo desfasado). Si la intención se retira antes de ese frame
    /// (`allow == false`), no puede haber acción de show: Java nunca se mostró
    /// por el motor y no hace falta hide.
    ///
    /// Es una regresión de DECISIÓN (la pareja `ime_sync_plan` +
    /// `ime_bridge_action` que ejecuta `sync_ime_state`); `resumed` en sí no se
    /// ejecuta en host porque exige event loop y ventana.
    #[test]
    fn ime_bridge_action_after_resume_without_intent_never_shows() {
        // Estado que deja `resumed`: espejo false y serial ya consumido.
        let applied = false;
        let request = 9;
        let seen = request;

        // Intención retirada antes del primer redraw: nadie pide IME.
        let allow = false;
        let request_is_new = allow && request != seen;
        let plan = ime_sync_plan(allow, applied, request, seen, true);
        assert!(
            !plan.apply,
            "sin intención no hay transición ni re-petición que aplicar"
        );
        assert_eq!(
            ime_bridge_action(plan, allow, request_is_new, false),
            ImeBridgeAction::None,
            "tras resume sin intención no se muestra ni se refresca la sesión"
        );
        assert_eq!(
            ime_bridge_action(plan, allow, request_is_new, true),
            ImeBridgeAction::None,
            "tampoco con una sesión del árbol todavía abierta"
        );

        // Control positivo: con la intención viva y foco, el MISMO estado de
        // resume sí abre en el primer sync (refresh porque no hay sesión).
        let allow = true;
        let request_is_new = allow && request != seen;
        let plan = ime_sync_plan(allow, applied, request, seen, true);
        assert_eq!(
            ime_bridge_action(plan, allow, request_is_new, false),
            ImeBridgeAction::SetVisible {
                visible: true,
                refresh: true
            }
        );
        // El sync actualiza el espejo al aplicar: el frame siguiente queda
        // quieto (no hay show repetido).
        let plan = ime_sync_plan(allow, allow, request, plan.seen, true);
        assert_eq!(
            ime_bridge_action(plan, allow, false, true),
            ImeBridgeAction::None
        );
    }

    #[test]
    fn sync_ime_state_without_window_consumes_request_without_opening() {
        let mut app = App::new(EngineConfig::default());
        let root = app
            .tree
            .create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        let field = app.tree.create_widget(
            Some(root),
            taffy::Style::default(),
            crate::tree::Paint::None,
        );
        app.tree.set_focusable(root, true);
        app.tree.set_focusable(field, true);
        app.tree.set_ime_active(field, true);
        app.tree.set_focus(Some(field));

        // Sin ventana no hay foco real: no se pide abrir, pero el serial se
        // consume igualmente (no queda pendiente para más adelante).
        app.tree.request_ime(field);
        let request = app.tree.ime_request_serial();
        assert_eq!(request, 1);
        app.sync_ime_state();
        assert!(
            !app.ime_allowed_state,
            "sin ventana/foco real no se abre el IME"
        );
        assert_eq!(app.ime_request_seen, request);

        // Frame quieto: ni llamada ni cambio de estado.
        app.sync_ime_state();
        assert!(!app.ime_allowed_state);
        assert_eq!(app.ime_request_seen, request);

        // Segundo toque: se consume una sola vez aunque no se aplique.
        app.tree.request_ime(field);
        let request = app.tree.ime_request_serial();
        assert_eq!(request, 2);
        app.sync_ime_state();
        assert!(!app.ime_allowed_state);
        assert_eq!(app.ime_request_seen, request);

        // Blur: el estado sigue cerrado y no hay peticiones fantasma.
        app.tree.set_focus(None);
        app.sync_ime_state();
        assert!(!app.ime_allowed_state);
        assert_eq!(app.ime_request_seen, request);
        app.sync_ime_state();
        assert!(!app.ime_allowed_state);
    }

    #[test]
    fn app_moves_frame_handler_out_of_config() {
        let config = EngineConfig {
            on_frame: Some(Box::new(|_tree: &mut WidgetTree, _info: FrameInfo| false)),
            ..EngineConfig::default()
        };
        let app = App::new(config);
        assert!(app.on_frame.is_some(), "el handler debe vivir en App");
        assert!(
            app.config.on_frame.is_none(),
            "la config debe quedar consumida (take en App::new)"
        );
        // Sin handler configurado: estado neutro del camino de animación.
        let app = App::new(EngineConfig::default());
        assert!(app.on_frame.is_none());
        assert!(
            app.frame_last.is_none(),
            "el primer frame debe partir con dt 0"
        );
        assert_eq!(app.frame_count, 0);
    }

    // ---- B0-M03: fase post-layout (decisión pura + contrato) -------------

    #[test]
    fn post_layout_decision_follows_layout_run() {
        // Política v1: el hook corre SOLO en frames con layout fresco.
        assert!(
            should_run_post_layout(true),
            "con layout recién computado la fase post-layout debe correr"
        );
        assert!(
            !should_run_post_layout(false),
            "sin layout nuevo no hay geometría fresca: no debe correr"
        );
    }

    #[test]
    fn tree_post_layout_hooks_follow_layout_ran_policy() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        tree.set_post_layout_hook(root, Box::new(|_tree: &mut WidgetTree, _id| {}));

        // Sin layout fresco no se despacha ningún hook.
        assert_eq!(run_tree_post_layout_hooks(&mut tree, false), 0);
        assert!(tree.compute_layout(
            root,
            taffy::prelude::Size {
                width: 100.0,
                height: 100.0,
            },
        ));
        // Con layout_ran sí; la misma política que el handler app-level.
        assert_eq!(run_tree_post_layout_hooks(&mut tree, true), 1);
        assert_eq!(run_tree_post_layout_hooks(&mut tree, true), 1);
    }

    #[test]
    fn post_layout_settle_budget_is_bounded_and_external_dirty_resets() {
        let mut budget = POST_LAYOUT_SETTLE_BUDGET;
        assert!(
            take_post_layout_settle(&mut budget, true),
            "primer dirty post-layout pide UN redraw de asentado"
        );
        assert_eq!(budget, 0);
        assert!(
            !take_post_layout_settle(&mut budget, true),
            "segundo dirty consecutivo NO encadena infinitamente"
        );
        let mut untouched = POST_LAYOUT_SETTLE_BUDGET;
        assert!(
            !take_post_layout_settle(&mut untouched, false),
            "sin layout sucio no se pide asentado ni se consume presupuesto"
        );
        assert_eq!(untouched, POST_LAYOUT_SETTLE_BUDGET);

        // Una petición EXTERNA renueva el presupuesto (mark_dirty centraliza
        // eventos/input/resize/drain).
        let mut app = App::new(EngineConfig::default());
        app.post_layout_settle_budget = 0;
        app.dirty = false;
        app.mark_dirty();
        assert!(app.dirty);
        assert_eq!(app.post_layout_settle_budget, POST_LAYOUT_SETTLE_BUDGET);
    }

    #[test]
    fn app_moves_post_layout_handler_out_of_config() {
        let config = EngineConfig {
            on_post_layout: Some(Box::new(|_tree: &mut WidgetTree, _viewport: [f32; 2]| {})),
            ..EngineConfig::default()
        };
        let app = App::new(config);
        assert!(
            app.on_post_layout.is_some(),
            "el handler post-layout debe vivir en App"
        );
        assert!(
            app.config.on_post_layout.is_none(),
            "la config debe quedar consumida (take en App::new)"
        );
        // Sin handler configurado: no-op (flujo clásico).
        let app = App::new(EngineConfig::default());
        assert!(app.on_post_layout.is_none());
    }

    #[test]
    fn app_moves_ime_handler_out_of_config() {
        let config = EngineConfig {
            on_ime: Some(Box::new(|_tree: &mut WidgetTree, _event: &ImeEvent| {})),
            ..EngineConfig::default()
        };
        let app = App::new(config);
        assert!(app.on_ime.is_some(), "el handler IME debe vivir en App");
        assert!(
            app.config.on_ime.is_none(),
            "la config debe quedar consumida (take en App::new)"
        );
        // Sin handler configurado: enrutado automático al editor enfocado.
        let app = App::new(EngineConfig::default());
        assert!(app.on_ime.is_none());
    }

    // ---- 1B.4/1B.6: enrutado IME automático vs modo manual ----------------

    /// Nodo hoja con receptor IME de prueba que registra los eventos recibidos.
    fn ime_auto_setup(
        app: &mut App,
        log: &std::rc::Rc<std::cell::RefCell<Vec<ImeEvent>>>,
    ) -> (crate::tree::WidgetId, crate::tree::WidgetId) {
        let root = app
            .tree
            .create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        let field = app.tree.create_widget(
            Some(root),
            taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let log = std::rc::Rc::clone(log);
        app.tree.set_ime_receiver(
            field,
            Box::new(move |_tree, event| {
                log.borrow_mut().push(event.clone());
                true
            }),
        );
        app.tree.set_focusable(field, true);
        app.tree.set_focus(Some(field));
        (root, field)
    }

    #[test]
    fn ime_auto_without_handler_commit_reaches_focused_editor() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut app = App::new(EngineConfig::default());
        let log = Rc::new(RefCell::new(Vec::new()));
        let (_root, _field) = ime_auto_setup(&mut app, &log);
        app.dirty = false;

        app.handle_ime_event(&ImeEvent::Commit("hola".to_string()));

        assert_eq!(
            log.borrow().as_slice(),
            &[ImeEvent::Commit("hola".to_string())],
            "sin handler el commit debe llegar al editor enfocado"
        );
        assert!(app.dirty, "un commit entregado pide frame");
    }

    #[test]
    fn ime_auto_with_handler_dispatches_only_handler_once() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let calls = Rc::new(RefCell::new(0usize));
        let counter = Rc::clone(&calls);
        let config = EngineConfig::default().with_ime_handler(Box::new(
            move |_tree: &mut WidgetTree, _event: &ImeEvent| {
                *counter.borrow_mut() += 1;
            },
        ));
        let mut app = App::new(config);
        let log = Rc::new(RefCell::new(Vec::new()));
        let (_root, _field) = ime_auto_setup(&mut app, &log);
        app.dirty = false;

        app.handle_ime_event(&ImeEvent::Commit("manual".to_string()));

        assert_eq!(*calls.borrow(), 1, "el handler corre exactamente una vez");
        assert!(
            log.borrow().is_empty(),
            "modo manual: el motor NO despacha además a `dispatch_ime`"
        );
        assert!(app.dirty, "el modo manual sigue pidiendo frame");
    }

    #[test]
    fn ime_auto_dispatch_allowed_skips_android_bridge_preedit_and_commit() {
        let preedit = ImeEvent::Preedit {
            text: "a".to_string(),
            cursor: None,
        };
        let commit = ImeEvent::Commit("a".to_string());

        assert!(
            !App::ime_auto_dispatch_allowed(true, &preedit),
            "el puente Android ya aplica el Preedit"
        );
        assert!(
            !App::ime_auto_dispatch_allowed(true, &commit),
            "el puente Android ya aplica el Commit"
        );
        assert!(
            App::ime_auto_dispatch_allowed(true, &ImeEvent::Enabled),
            "Enabled sigue el ruteo normal"
        );
        assert!(
            App::ime_auto_dispatch_allowed(true, &ImeEvent::Disabled),
            "Disabled sigue el ruteo normal"
        );
        assert!(
            App::ime_auto_dispatch_allowed(false, &preedit),
            "sin puente (desktop) el Preedit se despacha"
        );
        assert!(
            App::ime_auto_dispatch_allowed(false, &commit),
            "sin puente (desktop) el Commit se despacha"
        );
    }

    #[test]
    fn ime_auto_sync_consumes_reset_without_window() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut app = App::new(EngineConfig::default());
        let log = Rc::new(RefCell::new(Vec::new()));
        let (root, field) = ime_auto_setup(&mut app, &log);
        let _ = root;

        // Composición activa: el preedit con texto fija el dueño.
        app.handle_ime_event(&ImeEvent::Preedit {
            text: "com".to_string(),
            cursor: None,
        });
        assert_eq!(app.tree.ime_composition_owner(), Some(field));
        // Cambiar el foco cancela la composición y arma el reset one-shot.
        app.tree.set_focus(None);
        assert!(!app.ime_allowed_state, "sin ventana el IME nunca se aplicó");

        app.sync_ime_state();

        assert!(
            !app.tree.take_ime_reset_request(),
            "sync_ime_state retira el reset del árbol"
        );
        assert!(
            app.ime_reset_pending.is_some(),
            "sin ventana/foco el reset NO se pierde: queda pendiente"
        );
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    fn ime_1f_pending_reset_without_focus_holds_instead_of_consuming() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut app = App::new(EngineConfig::default());
        let log = Rc::new(RefCell::new(Vec::new()));
        let (_root, field) = ime_auto_setup(&mut app, &log);

        app.handle_ime_event(&ImeEvent::Preedit {
            text: "com".to_string(),
            cursor: None,
        });
        assert_eq!(app.tree.ime_composition_owner(), Some(field));
        // Cancelar la composición sin mover el foco del árbol: el reset queda
        // asociado al editor todavía enfocado.
        app.tree.clear_ime_receiver(field);

        // Sin ventana no hay foco real: el poll no puede aplicar el reset.
        app.sync_ime_state();
        let pending = app
            .ime_reset_pending
            .expect("sin foco el reset se conserva pendiente");
        assert_eq!(pending.focused, Some(field), "identidad del editor");
        assert_eq!(pending.request, app.tree.ime_request_serial());

        // Un frame posterior sin cambios tampoco lo consume.
        app.sync_ime_state();
        assert_eq!(
            app.ime_reset_pending,
            Some(pending),
            "el pendiente sobrevive frames sin foco"
        );
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    fn ime_1f_pending_reset_applies_on_focus_regain_only_for_same_session() {
        let mut app = App::new(EngineConfig::default());
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (_root, field) = ime_auto_setup(&mut app, &log);

        let origin = ImeResetOrigin {
            focused: Some(field),
            session: None,
            request: 0,
        };
        assert_eq!(
            ime_reset_action(origin, origin, true, true),
            ImeResetAction::Apply,
            "misma sesión + IME aplicado + foco de ventana: aplicar"
        );
        assert_eq!(
            ime_reset_action(origin, origin, true, false),
            ImeResetAction::Hold,
            "misma sesión pero sin foco de ventana: conservar"
        );
        assert_eq!(
            ime_reset_action(origin, origin, false, true),
            ImeResetAction::Hold,
            "misma sesión pero IME no aplicado: conservar"
        );
        assert_eq!(
            ime_reset_action(
                origin,
                ImeResetOrigin {
                    request: 1,
                    ..origin
                },
                true,
                true
            ),
            ImeResetAction::Discard,
            "serial IME distinto: sesión nueva, reset obsoleto"
        );
        assert_eq!(
            ime_reset_action(
                origin,
                ImeResetOrigin {
                    focused: None,
                    ..origin
                },
                true,
                true
            ),
            ImeResetAction::Discard,
            "editor destruido/desenfocado: reset obsoleto"
        );
    }

    #[cfg(not(target_os = "android"))]
    type ImeFieldLog = Rc<std::cell::RefCell<Vec<ImeEvent>>>;
    #[cfg(not(target_os = "android"))]
    type ImeTwoFieldsSetup = (
        crate::tree::WidgetId,
        crate::tree::WidgetId,
        ImeFieldLog,
        ImeFieldLog,
    );

    /// Dos editores bajo el MISMO root (un segundo `ime_auto_setup` crearía
    /// otra raíz y descolgaría la primera), cada uno con su receptor IME.
    #[cfg(not(target_os = "android"))]
    fn ime_two_fields_setup(app: &mut App) -> ImeTwoFieldsSetup {
        let root = app
            .tree
            .create_widget(None, taffy::Style::default(), crate::tree::Paint::None);
        let field1 = app.tree.create_widget(
            Some(root),
            taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let field2 = app.tree.create_widget(
            Some(root),
            taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let log1 = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log2 = Rc::new(std::cell::RefCell::new(Vec::new()));
        let l1 = Rc::clone(&log1);
        app.tree.set_ime_receiver(
            field1,
            Box::new(move |_tree, event| {
                l1.borrow_mut().push(event.clone());
                true
            }),
        );
        let l2 = Rc::clone(&log2);
        app.tree.set_ime_receiver(
            field2,
            Box::new(move |_tree, event| {
                l2.borrow_mut().push(event.clone());
                true
            }),
        );
        app.tree.set_focusable(field1, true);
        app.tree.set_focusable(field2, true);
        app.tree.set_focus(Some(field1));
        (field1, field2, log1, log2)
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    fn ime_1f_pending_reset_discarded_if_editor_changed() {
        let mut app = App::new(EngineConfig::default());
        let (field1, field2, _log1, _log2) = ime_two_fields_setup(&mut app);

        app.handle_ime_event(&ImeEvent::Preedit {
            text: "com".to_string(),
            cursor: None,
        });
        assert_eq!(app.tree.ime_composition_owner(), Some(field1));
        app.tree.clear_ime_receiver(field1);
        app.sync_ime_state();
        assert!(
            app.ime_reset_pending.is_some(),
            "sin foco de ventana queda pendiente"
        );

        // Cambiar de editor invalida la identidad del reset pendiente.
        app.tree.set_focus(Some(field2));
        app.sync_ime_state();
        assert!(
            app.ime_reset_pending.is_none(),
            "un reset de otra sesión se descarta, no se aplica"
        );
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    fn ime_1f_direct_commit_not_lost_after_discarded_reset() {
        let mut app = App::new(EngineConfig::default());
        let (field1, field2, _log1, log2) = ime_two_fields_setup(&mut app);

        // Composición en field1, cancelada al retirarle el receptor: arma
        // `ime_stale_commit` (descarta el primer commit directo).
        app.handle_ime_event(&ImeEvent::Preedit {
            text: "com".to_string(),
            cursor: None,
        });
        assert_eq!(app.tree.ime_composition_owner(), Some(field1));
        app.tree.clear_ime_receiver(field1);

        app.sync_ime_state();
        assert!(
            app.ime_reset_pending.is_some(),
            "sin foco de ventana el reset no se pierde"
        );

        app.tree.set_focus(Some(field2));
        app.sync_ime_state();
        assert!(
            app.ime_reset_pending.is_none(),
            "reset obsoleto descartado al cambiar de editor"
        );

        // El primer Commit directo de la sesión nueva es legítimo: el descarte
        // armado por el reset descartado debe haberse desarmado.
        app.handle_ime_event(&ImeEvent::Commit("ok".to_string()));
        assert_eq!(
            log2.borrow().as_slice(),
            &[ImeEvent::Commit("ok".to_string())],
            "no se pierde el commit directo tras descartar el reset"
        );
    }

    #[test]
    fn ime_auto_disabled_consumes_request_serial() {
        let mut app = App::new(EngineConfig::default());
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (root, field) = ime_auto_setup(&mut app, &log);
        let _ = root;
        app.tree.set_ime_active(field, true);
        app.tree.request_ime(field);
        let serial = app.tree.ime_request_serial();
        assert_eq!(serial, 1);

        app.handle_ime_event(&ImeEvent::Disabled);

        assert_eq!(
            app.ime_request_seen, serial,
            "Disabled sigue consumiendo el serial pendiente"
        );
    }

    /// Contrato B0-M03 sobre el árbol real (sin ventana): tras
    /// `compute_layout`, una mutación paint-only hecha por el hook se
    /// detecta con `needs_scene` y NO pide re-layout; una mutación de layout
    /// queda pendiente para el SIGUIENTE frame. Es exactamente lo que asume
    /// la invocación de `render_frame` entre `compute_layout` y
    /// `build_scene`.
    #[test]
    fn post_layout_contract_paint_only_vs_layout_mutations() {
        use crate::tree::Paint;

        let mut tree = WidgetTree::new();
        let solid = |color: [f32; 4]| Paint::Solid { color };
        // El widget observado NO es la raíz: `set_style` sobre la raíz
        // normaliza el tamaño (`percent(1.0)` + min/max auto) y el cambio
        // pedido se descartaría por la igualdad idempotente, que es otra
        // regla distinta de la que este test mide.
        let root = tree.create_widget(None, Default::default(), Paint::None);
        let id = tree.create_widget(Some(root), Default::default(), solid([1.0, 0.0, 0.0, 1.0]));
        let viewport = Size {
            width: 320.0,
            height: 200.0,
        };
        assert!(tree.compute_layout(root, viewport));
        // Escena del frame: deja los contadores al día.
        let mut scene = crate::scene::Scene::new();
        tree.build_scene(&mut scene);
        assert!(!tree.needs_layout(viewport));
        assert!(!tree.needs_scene());

        // Lo que un hook post-layout puede hacer sin re-dirtyar layout.
        tree.set_paint(id, solid([0.0, 1.0, 0.0, 1.0]));
        assert!(
            !tree.needs_layout(viewport),
            "set_paint de solo color NO debe pedir re-layout"
        );
        assert!(
            tree.needs_scene(),
            "la mutación paint-only debe entrar en la escena de ESTE frame"
        );

        // Volver a dejar los contadores al día y dirtyar layout: la
        // mutación NO se re-procesa en el frame, queda para el siguiente.
        tree.build_scene(&mut scene);
        let mut style = tree.style(id).clone();
        style.size.width = taffy::style_helpers::length(100.0);
        tree.set_style(id, style);
        assert!(
            tree.needs_layout(viewport),
            "una mutación de estilo debe quedar pendiente para el frame siguiente"
        );
    }

    // ---- Recuperación: decisión PURA (desktop + Android) ----

    #[test]
    fn device_lost_recovers_as_device_lost() {
        // `Renderer::device_lost()` es la señal consumida antes de cada
        // frame: con presupuesto, se recrea el renderer completo y la causa
        // reportada es `DeviceLost` (no se confunde con un fallo de
        // superficie).
        assert_eq!(
            surface_recovery_decision(None, SURFACE_RECOVERY_BUDGET, true),
            RecoveryDecision::Recover(RecoveryCause::DeviceLost)
        );
        // La señal tiene PRIORIDAD sobre el error observado: un error de
        // superficie durante un device perdido sigue siendo `DeviceLost`.
        assert_eq!(
            surface_recovery_decision(
                Some(&EngineError::SurfaceLost),
                SURFACE_RECOVERY_BUDGET,
                true
            ),
            RecoveryDecision::Recover(RecoveryCause::DeviceLost)
        );
        // `EngineError::DeviceLost` explícito (el que propaga la app al
        // detectar la señal antes del frame) también entra por la misma
        // senda con presupuesto, sin pasar por `SurfaceLost`.
        assert_eq!(
            surface_recovery_decision(
                Some(&EngineError::DeviceLost),
                SURFACE_RECOVERY_BUDGET,
                false
            ),
            RecoveryDecision::Recover(RecoveryCause::DeviceLost)
        );
        // Y con presupuesto parcial (intento intermedio de la serie).
        assert_eq!(
            surface_recovery_decision(Some(&EngineError::DeviceLost), 1, false),
            RecoveryDecision::Recover(RecoveryCause::DeviceLost)
        );
    }

    #[test]
    fn surface_lost_recovers_with_budget() {
        // `SurfaceLost` es recuperable en AMBAS plataformas (política
        // unificada): hotplug de monitor en desktop o NativeWindow muerto en
        // Android no deben matar la app con presupuesto disponible.
        assert_eq!(
            surface_recovery_decision(
                Some(&EngineError::SurfaceLost),
                SURFACE_RECOVERY_BUDGET,
                false
            ),
            RecoveryDecision::Recover(RecoveryCause::SurfaceLost)
        );
        // Y también con presupuesto parcial (intento intermedio de la serie).
        assert_eq!(
            surface_recovery_decision(Some(&EngineError::SurfaceLost), 1, false),
            RecoveryDecision::Recover(RecoveryCause::SurfaceLost)
        );
    }

    #[test]
    fn surface_validation_is_fatal() {
        // CONTRATO NUEVO: `SurfaceValidation` es un error de la APLICACIÓN
        // (uso inválido de wgpu), no un swapchain roto. Re-crear el renderer
        // no lo cura, así que es fatal de inmediato — antes se malgastaban
        // las 8 re-creaciones del presupuesto escondiendo el bug real.
        assert_eq!(
            surface_recovery_decision(
                Some(&EngineError::SurfaceValidation),
                SURFACE_RECOVERY_BUDGET,
                false
            ),
            RecoveryDecision::Fatal
        );
        assert_eq!(
            surface_recovery_decision(Some(&EngineError::SurfaceValidation), 1, false),
            RecoveryDecision::Fatal
        );
        assert_eq!(
            surface_recovery_decision(Some(&EngineError::SurfaceValidation), 0, false),
            RecoveryDecision::Fatal
        );
    }

    #[test]
    fn exhausted_budget_is_fatal_even_for_recoverable_errors() {
        // Agotado el presupuesto (ni 8 re-creaciones curaron el fallo), la
        // decisión es fatal: el ÚLTIMO recurso, nunca un bucle infinito.
        assert_eq!(
            surface_recovery_decision(Some(&EngineError::SurfaceLost), 0, false),
            RecoveryDecision::Fatal
        );
        // El presupuesto también acota el device perdido.
        assert_eq!(
            surface_recovery_decision(None, 0, true),
            RecoveryDecision::Fatal
        );
        assert_eq!(
            surface_recovery_decision(Some(&EngineError::DeviceLost), 0, false),
            RecoveryDecision::Fatal
        );
        // Los errores que NO son recuperables son fatales SIEMPRE, con o sin
        // presupuesto.
        assert_eq!(
            surface_recovery_decision(
                Some(&EngineError::NoSurfaceFormat),
                SURFACE_RECOVERY_BUDGET,
                false
            ),
            RecoveryDecision::Fatal
        );
    }

    #[test]
    fn successful_present_restores_recovery_budget() {
        // El reset del presupuesto tras un present exitoso vive en
        // `restore_surface_budget` (llamado por `render_frame` con
        // `FrameOutcome::Presented`): un episodio curado (hotplug,
        // suspend/resume, device recuperado) no debe condicionar los futuros.
        let mut app = App::new(EngineConfig::default());
        app.surface_recovery_budget = 0;
        app.restore_surface_budget();
        assert_eq!(app.surface_recovery_budget, SURFACE_RECOVERY_BUDGET);
        // Y con el presupuesto restaurado, un `Lost` vuelve a ser recuperable:
        // exactamente el estado que deja un present exitoso.
        assert_eq!(
            surface_recovery_decision(
                Some(&EngineError::SurfaceLost),
                app.surface_recovery_budget,
                false
            ),
            RecoveryDecision::Recover(RecoveryCause::SurfaceLost)
        );
    }

    // ---- Política Android: decisión pura de insets de raíz --------------

    #[test]
    fn android_default_policy_keeps_safe_area_margins() {
        // Default = SafeArea: el contenido arranca debajo de las barras.
        let logical = [8.0, 24.0, 8.0, 16.0];
        assert_eq!(
            android_root_insets_for(
                AndroidWindowPolicy::SafeArea,
                AndroidSetupState::Ready,
                logical
            ),
            Some(logical),
            "SafeArea aplica los insets lógicos; el IME no está incluido"
        );
    }

    #[test]
    fn android_edge_to_edge_policy_applies_no_root_margins() {
        let logical = [8.0, 24.0, 8.0, 16.0];
        assert_eq!(
            android_root_insets_for(
                AndroidWindowPolicy::EdgeToEdge,
                AndroidSetupState::Ready,
                logical
            ),
            Some([0.0; 4]),
            "EdgeToEdge no añade márgenes (contenido detrás de las barras)"
        );
    }

    #[test]
    fn android_pending_setup_does_not_touch_root_insets() {
        // Mientras el setup JNI no publique resultado, el motor no puede saber
        // si el sistema sigue reservando: no toca los márgenes.
        assert_eq!(
            android_root_insets_for(
                AndroidWindowPolicy::SafeArea,
                AndroidSetupState::Pending,
                [8.0, 24.0, 8.0, 16.0]
            ),
            None
        );
    }

    #[test]
    fn android_failed_setup_degrades_to_zero_margins() {
        // Sin edge-to-edge fiable NO se añaden márgenes de motor: el sistema
        // gestiona las barras y sumar padding duplicaría la reserva.
        assert_eq!(
            android_root_insets_for(
                AndroidWindowPolicy::SafeArea,
                AndroidSetupState::Failed,
                [8.0, 24.0, 8.0, 16.0]
            ),
            Some([0.0; 4])
        );
    }

    #[test]
    fn android_pending_timeout_policy_uses_the_probe_budget_once() {
        // Aún con presupuesto: seguir sondeando.
        assert_eq!(
            android_pending_action(ANDROID_INSETS_PROBE_BUDGET),
            AndroidPendingAction::ProbeAgain
        );
        assert_eq!(
            android_pending_action(1),
            AndroidPendingAction::ProbeAgain,
            "el último frame todavía reintenta"
        );
        // Agotado: reclamar el fallo UNA vez (el CAS real vive en el motor).
        assert_eq!(
            android_pending_action(0),
            AndroidPendingAction::ClaimFailure
        );
    }

    // ---- IME Android: scheduler de dos fases (política pura) -------------

    /// Entorno activo del runtime: petición aplicada, foco y renderer vivos.
    const IME_ENV_ACTIVE: ImeProbeEnv = ImeProbeEnv {
        allow: true,
        window_focused: true,
        renderer_alive: true,
    };

    fn due_none() -> ImeProbeDue {
        ImeProbeDue {
            request: false,
            watchdog: false,
        }
    }

    fn due_request() -> ImeProbeDue {
        ImeProbeDue {
            request: true,
            watchdog: false,
        }
    }

    fn due_watchdog() -> ImeProbeDue {
        ImeProbeDue {
            request: false,
            watchdog: true,
        }
    }

    fn due_both() -> ImeProbeDue {
        ImeProbeDue {
            request: true,
            watchdog: true,
        }
    }

    #[test]
    fn ime_probe_budget_is_bounded_and_programs_next_sample() {
        assert_eq!(IME_PROBE_DELAY, Duration::from_millis(200));
        assert_eq!(IME_WATCHDOG_INTERVAL, Duration::from_millis(250));
        assert_eq!(IME_PROBE_SAMPLES, 4, "4 muestras ≈ 1 s como máximo");
        let total = IME_PROBE_DELAY + IME_WATCHDOG_INTERVAL * (u32::from(IME_PROBE_SAMPLES) - 1);
        assert!(
            total <= Duration::from_secs(1),
            "la ventana de apertura no supera ~1 s"
        );

        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        assert_eq!(state.request_kind(), Some(ImeProbeKind::Opening));
        assert_eq!(state.next_deadline(), Some(now + IME_PROBE_DELAY));
        assert_eq!(
            state.loop_wake(),
            ImeLoopWake::WaitUntil(now + IME_PROBE_DELAY)
        );
        assert_eq!(state.take_due(now), due_none(), "recién armado no vence");
        assert_eq!(
            state.take_due(now + IME_PROBE_DELAY - Duration::from_millis(1)),
            due_none(),
            "un milisegundo antes no vence"
        );
        assert_eq!(
            state.take_due(now + IME_PROBE_DELAY),
            due_request(),
            "el instante exacto del deadline vence"
        );

        let mut tick = now + IME_PROBE_DELAY;
        for sample in 1..=IME_PROBE_SAMPLES {
            // Cero VÁLIDO (el teclado aún no aparece): consume una muestra.
            state.observe(due_request(), ImeChannel::Known(0), IME_ENV_ACTIVE, tick);
            if sample < IME_PROBE_SAMPLES {
                let next = state.next_deadline().expect("aún queda presupuesto");
                assert_eq!(next, tick + IME_WATCHDOG_INTERVAL);
                assert!(next > tick, "nunca se reprograma en el pasado");
                assert_eq!(state.request_kind(), Some(ImeProbeKind::Opening));
                tick = next;
            }
        }
        assert_eq!(
            state.request_kind(),
            None,
            "presupuesto agotado sin publicar IME"
        );
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
    }

    #[test]
    fn ime_opening_probe_survives_past_200ms_and_hands_over_to_watchdog() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        // > 200 ms: el canal aún no publica y la obligación sigue viva.
        let first = now + IME_PROBE_DELAY;
        state.observe(due_request(), ImeChannel::Known(0), IME_ENV_ACTIVE, first);
        let second = state.next_deadline().expect("segunda muestra");
        assert_eq!(second, first + IME_WATCHDOG_INTERVAL);
        // La segunda muestra ve el teclado: termina la apertura y pasa al
        // watchdog visible.
        state.observe(
            due_request(),
            ImeChannel::Known(TEST_IME_PHYSICAL),
            IME_ENV_ACTIVE,
            second,
        );
        assert_eq!(state.request_kind(), None);
        assert_eq!(
            state.watchdog_deadline(),
            Some(second + IME_WATCHDOG_INTERVAL)
        );
        assert_eq!(
            state.loop_wake(),
            ImeLoopWake::WaitUntil(second + IME_WATCHDOG_INTERVAL)
        );
    }

    #[test]
    fn ime_channel_distinguishes_error_unknown_and_zero() {
        assert_eq!(ime_channel(None), ImeChannel::Unknown, "None NO es un cero");
        assert_eq!(ime_channel(Some(0)), ImeChannel::Known(0));
        assert_eq!(
            ime_channel(Some(TEST_IME_PHYSICAL)),
            ImeChannel::Known(TEST_IME_PHYSICAL)
        );
        assert_eq!(ImeChannel::Unknown.known_px(), None);
        assert_eq!(ImeChannel::Unavailable.known_px(), None);
        assert_eq!(ImeChannel::Known(0).known_px(), Some(0));
        assert_eq!(
            ImeChannel::Known(TEST_IME_PHYSICAL).known_px(),
            Some(TEST_IME_PHYSICAL)
        );
    }

    #[test]
    fn ime_persistent_invalid_channel_is_bounded_without_watchdog_loop() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        let mut tick = now + IME_PROBE_DELAY;
        for sample in 1..=IME_PROBE_SAMPLES {
            // `Unknown` (safe area sin canal IME) y `Unavailable` (fallo
            // total) no se interpretan como teclado cerrado.
            let channel = if sample % 2 == 0 {
                ImeChannel::Unknown
            } else {
                ImeChannel::Unavailable
            };
            state.observe(due_request(), channel, IME_ENV_ACTIVE, tick);
            if let Some(next) = state.next_deadline() {
                assert!(next > tick, "reintento acotado, nunca en el pasado");
                assert_eq!(
                    state.watchdog_deadline(),
                    None,
                    "sin watchdog derivado de un canal inválido"
                );
                tick = next;
            }
        }
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait, "sin bucle infinito");

        // Un watchdog vencido con canal inválido se detiene y no se rearma.
        state.arm_watchdog(now + Duration::from_secs(1));
        let expired = now + Duration::from_secs(2);
        state.observe(
            due_watchdog(),
            ImeChannel::Unavailable,
            IME_ENV_ACTIVE,
            expired,
        );
        assert_eq!(state.watchdog_deadline(), None);
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
    }

    #[test]
    fn ime_watchdog_visible_sequence_300_0_300_with_ingest() {
        let store = SafeAreaStore::new();
        let now = Instant::now();
        let visible = crate::android_insets::InsetsReading {
            safe_area: [0; 4],
            ime_bottom: Some(300),
        };
        let closed = crate::android_insets::InsetsReading {
            safe_area: [0; 4],
            ime_bottom: Some(0),
        };

        // 300 px visibles: el store publica el teclado y `ensure` arma el
        // watchdog (sin petición nueva).
        assert!(ingest_insets_reading(&store, visible, 1.0));
        assert_eq!(store.keyboard_inset(), 300.0);
        let mut state = ImeProbeState::default();
        state.ensure(IME_ENV_ACTIVE, store.keyboard_inset(), now);
        assert_eq!(state.watchdog_deadline(), Some(now + IME_WATCHDOG_INTERVAL));

        // Lectura válida > 0: el watchdog sigue vivo.
        let tick = now + IME_WATCHDOG_INTERVAL;
        state.observe(
            due_watchdog(),
            ime_channel(visible.ime_bottom),
            IME_ENV_ACTIVE,
            tick,
        );
        assert_eq!(
            state.watchdog_deadline(),
            Some(tick + IME_WATCHDOG_INTERVAL)
        );
        assert_eq!(state.request_kind(), None);

        // 0 VÁLIDO: cierre detectado, store limpio y watchdog detenido.
        let tick2 = tick + IME_WATCHDOG_INTERVAL;
        assert!(ingest_insets_reading(&store, closed, 1.0));
        assert_eq!(store.keyboard_inset(), 0.0);
        state.observe(
            due_watchdog(),
            ime_channel(closed.ime_bottom),
            IME_ENV_ACTIVE,
            tick2,
        );
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);

        // 300 otra vez (otro toque/reapertura): se vuelve a vigilar.
        assert!(ingest_insets_reading(&store, visible, 1.0));
        state.ensure(IME_ENV_ACTIVE, store.keyboard_inset(), tick2);
        assert_eq!(
            state.watchdog_deadline(),
            Some(tick2 + IME_WATCHDOG_INTERVAL)
        );
    }

    #[test]
    fn ime_watchdog_consumption_preserves_pending_request() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        // El watchdog D vence ANTES que la petición P.
        state.arm_watchdog(now); // D = now + 250
        state.arm_request(ImeProbeKind::Opening, now + Duration::from_millis(100)); // P = now + 300
        let d = now + IME_WATCHDOG_INTERVAL;
        assert_eq!(state.take_due(d), due_watchdog());
        // `next_deadline` solo programa: antes de consumir elige D (más
        // temprano).
        assert_eq!(state.next_deadline(), Some(d));

        // D consumido con un 0 válido: sólo se apaga el watchdog; P sobrevive.
        state.observe(due_watchdog(), ImeChannel::Known(0), IME_ENV_ACTIVE, d);
        assert_eq!(state.watchdog_deadline(), None);
        assert_eq!(state.request_kind(), Some(ImeProbeKind::Opening));
        let pending = now + Duration::from_millis(100) + IME_PROBE_DELAY;
        assert_eq!(state.next_deadline(), Some(pending));
        assert_eq!(state.take_due(pending), due_request());
    }

    #[test]
    fn ime_cancel_forces_wait_even_after_expired_deadline() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        state.arm_watchdog(now);
        assert!(matches!(state.loop_wake(), ImeLoopWake::WaitUntil(_)));

        // El WaitUntil queda vencido (p. ej. llega Focused(false) después).
        let expired = now + Duration::from_secs(5);
        assert_eq!(state.take_due(expired), due_both());
        state.cancel_all();
        assert_eq!(
            state.loop_wake(),
            ImeLoopWake::Wait,
            "sin deadline SIEMPRE Wait: nunca se deja un WaitUntil vencido"
        );
        assert_eq!(state.take_due(expired), due_none());
    }

    #[test]
    fn ime_ensure_only_arms_visible_watchdog_and_never_creates_requests() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        let unfocused = ImeProbeEnv {
            window_focused: false,
            ..IME_ENV_ACTIVE
        };
        let no_renderer = ImeProbeEnv {
            renderer_alive: false,
            ..IME_ENV_ACTIVE
        };

        // Sin foco o sin renderer no se crean timers.
        state.ensure(unfocused, TEST_KEYBOARD, now);
        state.ensure(no_renderer, TEST_KEYBOARD, now);
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);

        // IME visible: `ensure` arma SOLO el watchdog, sin inventar petición.
        state.ensure(IME_ENV_ACTIVE, TEST_KEYBOARD, now);
        assert_eq!(state.watchdog_deadline(), Some(now + IME_WATCHDOG_INTERVAL));
        assert_eq!(
            state.request_kind(),
            None,
            "ensure no crea obligaciones de petición"
        );

        // `allow == true` con canal a cero no abre ni resucita presupuesto.
        state.cancel_all();
        state.ensure(IME_ENV_ACTIVE, 0.0, now);
        assert_eq!(state.request_kind(), None);
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);

        // IME visible con `allow == false`: watchdog sí (detectar el cierre).
        state.cancel_all();
        let closing = ImeProbeEnv {
            allow: false,
            ..IME_ENV_ACTIVE
        };
        state.ensure(closing, TEST_KEYBOARD, now);
        assert_eq!(state.watchdog_deadline(), Some(now + IME_WATCHDOG_INTERVAL));
        assert_eq!(state.request_kind(), None);

        // Un evento no pospone un deadline ya pendiente.
        state.cancel_all();
        state.arm_watchdog(now);
        state.ensure(
            IME_ENV_ACTIVE,
            TEST_KEYBOARD,
            now + Duration::from_millis(100),
        );
        assert_eq!(
            state.watchdog_deadline(),
            Some(now + IME_WATCHDOG_INTERVAL),
            "el min solo se aplica al programar, sin posponer"
        );
    }

    #[test]
    fn ime_ensure_preserves_pending_request_and_its_budget() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        let first = now + IME_PROBE_DELAY;
        state.observe(due_request(), ImeChannel::Known(0), IME_ENV_ACTIVE, first);
        let pending = state.next_deadline().expect("segunda muestra");
        assert_eq!(pending, first + IME_WATCHDOG_INTERVAL);

        // `ensure` conserva request, deadline y muestras restantes.
        state.ensure(IME_ENV_ACTIVE, 0.0, first + Duration::from_millis(10));
        assert_eq!(state.request_kind(), Some(ImeProbeKind::Opening));
        assert_eq!(state.next_deadline(), Some(pending));

        // Repetir `ensure` entre muestras no reinicia el presupuesto: las 3
        // muestras restantes agotan la obligación.
        let mut tick = pending;
        for _ in 0..(IME_PROBE_SAMPLES - 1) {
            state.observe(due_request(), ImeChannel::Known(0), IME_ENV_ACTIVE, tick);
            state.ensure(IME_ENV_ACTIVE, 0.0, tick);
            tick += IME_WATCHDOG_INTERVAL;
        }
        assert_eq!(state.request_kind(), None, "el presupuesto no se reinició");
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
    }

    #[test]
    fn ime_ensure_after_close_or_exhaustion_never_resurrects_budget() {
        let now = Instant::now();
        let closing = ImeProbeEnv {
            allow: false,
            ..IME_ENV_ACTIVE
        };

        // Cierre confirmado con 0 válido.
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Closing, now);
        let tick = now + IME_PROBE_DELAY;
        state.observe(due_request(), ImeChannel::Known(0), closing, tick);
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
        // Eventos repetidos con allow=true e inset 0 no abren nada.
        for step in 0u64..5 {
            state.ensure(
                IME_ENV_ACTIVE,
                0.0,
                tick + Duration::from_millis(step * 1_000),
            );
            assert_eq!(state.request_kind(), None);
            assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
        }

        // Presupuesto de apertura agotado sin publicar IME.
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        let mut t = now + IME_PROBE_DELAY;
        for _ in 0..IME_PROBE_SAMPLES {
            state.observe(due_request(), ImeChannel::Known(0), IME_ENV_ACTIVE, t);
            t += IME_WATCHDOG_INTERVAL;
        }
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
        for step in 0u64..5 {
            state.ensure(IME_ENV_ACTIVE, 0.0, t + Duration::from_millis(step * 1_000));
            assert_eq!(state.request_kind(), None);
            assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
        }
        // Sólo una petición REAL (set_ime_allowed) reabre una obligación.
        state.arm_request(ImeProbeKind::Opening, t);
        assert_eq!(state.request_kind(), Some(ImeProbeKind::Opening));
        assert_eq!(state.next_deadline(), Some(t + IME_PROBE_DELAY));
    }

    #[test]
    fn ime_watchdog_is_armed_after_a_valid_visible_read() {
        // La ingesta válida publica el IME y la vigilancia se arma desde esa
        // lectura (el runtime llama `ensure` tras CUALQUIER lectura válida,
        // no solo tras `Resized`).
        let store = SafeAreaStore::new();
        let now = Instant::now();
        let reading = crate::android_insets::InsetsReading {
            safe_area: [0; 4],
            ime_bottom: Some(TEST_IME_PHYSICAL),
        };
        assert!(ingest_insets_reading(&store, reading, 1.0));
        let mut state = ImeProbeState::default();
        state.ensure(IME_ENV_ACTIVE, store.keyboard_inset(), now);
        assert_eq!(state.watchdog_deadline(), Some(now + IME_WATCHDOG_INTERVAL));
        assert_eq!(state.request_kind(), None);
    }

    #[test]
    fn ime_due_both_channels_are_consumed_independently() {
        let now = Instant::now();
        let tick = now + IME_WATCHDOG_INTERVAL;
        for ime in [
            ImeChannel::Known(0),
            ImeChannel::Known(TEST_IME_PHYSICAL),
            ImeChannel::Unknown,
            ImeChannel::Unavailable,
        ] {
            let mut state = ImeProbeState::default();
            state.arm_request(ImeProbeKind::Opening, now);
            state.arm_watchdog(now);
            assert_eq!(state.take_due(tick), due_both());

            state.observe(due_both(), ime, IME_ENV_ACTIVE, tick);
            match ime {
                ImeChannel::Known(px) if px > 0 => {
                    assert_eq!(state.request_kind(), None, "apertura confirmada");
                    assert_eq!(
                        state.watchdog_deadline(),
                        Some(tick + IME_WATCHDOG_INTERVAL),
                        "IME visible mantiene watchdog"
                    );
                }
                _ => {
                    assert_eq!(
                        state.request_kind(),
                        Some(ImeProbeKind::Opening),
                        "0/invalid consume una muestra acotada"
                    );
                    assert_eq!(
                        state.watchdog_deadline(),
                        None,
                        "0/invalid no rearma el watchdog"
                    );
                    assert!(state.next_deadline().expect("reintento") > tick);
                }
            }
        }
    }

    #[test]
    fn ime_closing_probe_hands_over_to_watchdog_and_confirms_close() {
        let now = Instant::now();
        let closing = ImeProbeEnv {
            allow: false,
            ..IME_ENV_ACTIVE
        };
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Closing, now);
        let tick = now + IME_PROBE_DELAY;
        // Aún visible tras el hide: pasa al watchdog (sin reabrir el IME).
        state.observe(
            due_request(),
            ImeChannel::Known(TEST_IME_PHYSICAL),
            closing,
            tick,
        );
        assert_eq!(state.request_kind(), None);
        assert_eq!(
            state.watchdog_deadline(),
            Some(tick + IME_WATCHDOG_INTERVAL)
        );
        // El watchdog lee 0 válido: cierre confirmado, sin timers.
        let tick2 = tick + IME_WATCHDOG_INTERVAL;
        state.observe(due_watchdog(), ImeChannel::Known(0), closing, tick2);
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);
    }

    #[test]
    fn ime_opening_turns_into_closing_when_allow_turns_false() {
        let now = Instant::now();
        let closing = ImeProbeEnv {
            allow: false,
            ..IME_ENV_ACTIVE
        };
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        let tick = now + IME_PROBE_DELAY;
        state.observe(due_request(), ImeChannel::Known(0), closing, tick);
        assert_eq!(
            state.request_kind(),
            Some(ImeProbeKind::Closing),
            "el cierre cancela la apertura y pide comprobación de hide"
        );
        let next = state.next_deadline().expect("comprobación de cierre");
        assert_eq!(next, tick + IME_PROBE_DELAY);
        assert!(next > tick, "sin busy-loop");
    }

    #[test]
    fn ime_new_request_replaces_the_pending_obligation() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_request(ImeProbeKind::Opening, now);
        // Consumir la primera muestra y una nueva petición real (otro toque).
        let first = now + IME_PROBE_DELAY;
        state.observe(due_request(), ImeChannel::Known(0), IME_ENV_ACTIVE, first);
        let replacement = first + Duration::from_millis(50);
        state.arm_request(ImeProbeKind::Opening, replacement);
        assert_eq!(
            state.next_deadline(),
            Some(replacement + IME_PROBE_DELAY),
            "el presupuesto se reinicia con la petición nueva, no se mezcla"
        );
    }

    #[test]
    fn ime_watchdog_observing_zero_does_not_touch_request_or_policy() {
        let now = Instant::now();
        let mut state = ImeProbeState::default();
        state.arm_watchdog(now);
        let tick = now + IME_WATCHDOG_INTERVAL;
        state.observe(due_watchdog(), ImeChannel::Known(0), IME_ENV_ACTIVE, tick);
        assert_eq!(state.loop_wake(), ImeLoopWake::Wait);

        // Observar 0 no llama a set_ime_allowed ni consume serial: el plan del
        // frame sigue quieto y sólo un toque nuevo reabre.
        let allow = true;
        let applied = true; // el teclado estaba abierto: el cierre no lo cambia
        let request = 5u64;
        let seen = request;
        let plan = ime_sync_plan(allow, applied, request, seen, true);
        assert!(
            !plan.apply,
            "observar el cierre no reaplica set_ime_allowed"
        );
        assert_eq!(plan.seen, request, "el serial no se toca al observar 0");
        let plan = ime_sync_plan(allow, applied, request + 1, seen, true);
        assert!(plan.apply, "el toque existente reabre (best effort)");
        assert_eq!(plan.seen, request + 1);
        assert!(!ime_sync_plan(allow, applied, request + 1, plan.seen, true).apply);
    }

    #[test]
    fn clipboard_solo_abre_el_gate_con_foco_real_de_ventana() {
        // `Resumed` no es prueba de primer plano: no toca el gate.
        assert_eq!(
            clipboard_foreground_for(ClipboardForegroundEvent::Resumed),
            None,
            "Resumed por sí solo no habilita el clipboard"
        );
        // El único evento que abre el gate es el foco REAL de ventana.
        assert_eq!(
            clipboard_foreground_for(ClipboardForegroundEvent::FocusGained),
            Some(true)
        );
        // Pérdida de foco y suspensión fallan cerrado.
        assert_eq!(
            clipboard_foreground_for(ClipboardForegroundEvent::FocusLost),
            Some(false)
        );
        assert_eq!(
            clipboard_foreground_for(ClipboardForegroundEvent::Suspended),
            Some(false)
        );
    }

    #[test]
    fn app_poll_selection_menu_delega_en_el_pump_w1_sin_android() {
        use crate::text_selection::test_support::{FakeShowMode, install_fake_on};
        use crate::text_selection::{
            SelectionAction, SelectionMenuEvent, SelectionMenuMask, SelectionMenuOptions,
            SelectionMenuOutcome, SelectionMenuRect, TouchSelection, action_handler,
            open_menu_with_context,
        };

        let mut app = App::new(EngineConfig::default());
        let root = app.tree.create_widget(
            None,
            crate::taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let owner = app.tree.create_widget(
            Some(root),
            crate::taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let guard = install_fake_on(&mut app.tree, FakeShowMode::Echo);
        let state = Rc::new(std::cell::RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut app.tree,
            &state,
            owner,
            SelectionMenuOptions {
                rect: SelectionMenuRect::new(10.0, 20.0, 30.0, 18.0),
                fallback_position: [0.0, 0.0],
                mask: SelectionMenuMask::ALL,
                attach_handles: false,
                preserve_ime: false,
            },
            action_handler(|_tree, _action| {}),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("el presenter falso debía mostrar la sesión nativa");
        };
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Copy,
            });

        // `App` delega UNA vez por frame en el pump global de W1; sin evento
        // pendiente la segunda llamada no consume nada.
        assert!(app.poll_selection_menu());
        assert!(!app.poll_selection_menu());
        assert!(
            !state.borrow().is_active(),
            "W1 limpia la sesión al aplicar la acción"
        );
    }

    /// S-D: sin un long press activo, `App` pasa `None` al pump; un `Dismiss`
    /// espontáneo conserva el teardown clásico aunque la ruta preserve IME.
    #[test]
    fn app_poll_selection_menu_passes_no_serial_without_long_press() {
        use crate::text_selection::test_support::{FakeShowMode, install_fake_on};
        use crate::text_selection::{
            SelectionMenuEvent, SelectionMenuMask, SelectionMenuOptions, SelectionMenuOutcome,
            SelectionMenuRect, TouchSelection, action_handler, open_menu_with_context,
        };

        let mut app = App::new(EngineConfig::default());
        let root = app.tree.create_widget(
            None,
            crate::taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let owner = app.tree.create_widget(
            Some(root),
            crate::taffy::Style::default(),
            crate::tree::Paint::None,
        );
        let guard = install_fake_on(&mut app.tree, FakeShowMode::Echo);
        let state = Rc::new(std::cell::RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut app.tree,
            &state,
            owner,
            SelectionMenuOptions {
                rect: SelectionMenuRect::new(10.0, 20.0, 30.0, 18.0),
                fallback_position: [0.0, 0.0],
                mask: SelectionMenuMask::ALL,
                attach_handles: true,
                preserve_ime: true,
            },
            action_handler(|_tree, _action| {}),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("el presenter falso debía mostrar la sesión nativa");
        };
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });

        assert!(app.poll_selection_menu());
        assert!(
            !state.borrow().is_active(),
            "sin long press, `App` pasa None y el Dismiss hace teardown"
        );
        assert!(state.borrow().native_token().is_none());
    }

    /// W5c: el wake que solo agenda `openPending:` no pide frame; el wake
    /// final/redundante sí, para drenar el evento ya encolado.
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_selection_wake_solo_agendado_no_pide_frame() {
        assert!(
            !selection_menu_wake_marks_dirty(true),
            "solo agendar openPending: no requiere dirty/pump inmediato"
        );
        assert!(
            selection_menu_wake_marks_dirty(false),
            "wake final/redundante marca dirty para el pump"
        );
    }

    /// W5c: sin `NSWindow`/`NSView` no se puede construir el presenter real en
    /// tests headless. Se cubre la parte App que no toca AppKit: el teardown
    /// debe ser idempotente y dejar los campos limpios (sin retirar un
    /// presenter ajeno porque el id es propio).
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_selection_menu_teardown_es_idempotente_sin_window() {
        let mut app = App::new(EngineConfig::default());
        assert!(app.mac_selection_menu.is_none());
        assert!(app.mac_selection_menu_presenter.is_none());
        assert!(app.mac_selection_menu_proxy.is_none());
        assert!(
            !app.cancel_mac_selection_menu(),
            "sin ruta activa el cancel es no-op"
        );

        app.remove_mac_selection_menu();
        app.remove_mac_selection_menu();
        app.teardown_mac_selection_menu();
        app.teardown_mac_selection_menu();

        assert!(app.mac_selection_menu.is_none());
        assert!(app.mac_selection_menu_presenter.is_none());
        assert!(app.mac_selection_menu_proxy.is_none());
    }

    /// Espera acotada con sleeps cortos, para tests que observan workers.
    fn wait_until_app(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if predicate() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        predicate()
    }

    fn accepted_app(admission: crate::state::Admission) -> crate::state::TaskHandle {
        match admission {
            crate::state::Admission::Accepted(handle)
            | crate::state::Admission::Replaced(handle) => handle,
            crate::state::Admission::Rejected(reason) => {
                panic!("admisión rechazada: {reason:?}")
            }
        }
    }

    /// B26/I-31 — soltar la `App` cierra SOLO su sesión: la tarea admitida en
    /// la sesión headless sigue ejecutándose y publica `Ready`.
    #[test]
    fn b26_headless_survives_app() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let app = App::new(EngineConfig::default());
        let app_session = app
            .tree
            .task_session()
            .expect("la App debe abrir su sesión de tareas");
        let executor = crate::state::default_executor().expect("ejecutor por defecto");
        let headless = executor.headless_session();

        let resource = crate::state::Resource::<&'static str, String>::default();
        let handle = accepted_app(
            resource.load_cancellable(crate::state::TaskOptions::default(), |_| Ok("headless")),
        );

        drop(app);
        assert!(
            app_session.is_closed(),
            "el Drop de la App cierra su propia sesión"
        );
        assert!(
            !headless.is_closed(),
            "la sesión headless del proceso no la cierra una App"
        );
        assert!(
            wait_until_app(
                || matches!(
                    resource.snapshot(),
                    crate::state::ResourceState::Ready("headless")
                ),
                Duration::from_secs(5),
            ),
            "la tarea headless sigue viva y publica su resultado"
        );
        assert!(
            wait_until_app(|| handle.is_finished(), Duration::from_secs(5)),
            "la tarea headless termina físicamente"
        );
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// B29/I-46 — cada `App` abre una sesión con id propio y no cerrada;
    /// soltar otra `App` no cancela la tarea admitida en la primera.
    #[test]
    fn b29_recreate_app_new_session() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let app_a = App::new(EngineConfig::default());
        let session_a = app_a
            .tree
            .task_session()
            .expect("la App A debe abrir su sesión");
        let id_a = session_a.id();
        drop(app_a);
        assert!(session_a.is_closed(), "A cierra su sesión al soltarse");

        let app_b = App::new(EngineConfig::default());
        let session_b = app_b
            .tree
            .task_session()
            .expect("la App B debe abrir su sesión");
        assert_ne!(session_b.id(), id_a, "la App B abre una sesión nueva");
        assert!(!session_b.is_closed(), "la sesión de B nace abierta");

        let resource = crate::state::Resource::<&'static str, String>::default();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let handle = accepted_app(resource.load_cancellable_in(
            &session_b,
            crate::state::TaskOptions::default(),
            move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok("b")
            },
        ));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea de B arranca bloqueada");

        let app_c = App::new(EngineConfig::default());
        let session_c = app_c
            .tree
            .task_session()
            .expect("la App C debe abrir su sesión");
        drop(app_c);
        assert!(session_c.is_closed(), "C cierra solo su sesión");
        assert!(!session_b.is_closed(), "soltar C no cierra la sesión de B");
        assert!(
            !handle.is_finished(),
            "soltar C no cancela la tarea admitida en B"
        );

        let _ = release_tx.send(());
        assert!(
            wait_until_app(
                || matches!(resource.snapshot(), crate::state::ResourceState::Ready("b")),
                Duration::from_secs(5),
            ),
            "la tarea de B publica tras soltar C"
        );
        assert!(
            wait_until_app(|| handle.is_finished(), Duration::from_secs(5)),
            "la tarea de B termina normalmente"
        );
        drop(app_b);
        assert!(session_b.is_closed(), "B cierra su sesión al soltarse");
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// R-1 — `App::new` no abre la sesión de tareas: sin `task_session()` no
    /// se crea el ejecutor por defecto, no se levantan workers y el `Drop` no
    /// bloquea.
    #[test]
    fn app_new_does_not_open_task_session_until_requested() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        assert!(
            !crate::state::executor::default_executor_started_for_tests(),
            "el punto de partida no tiene ejecutor por defecto"
        );

        let app = App::new(EngineConfig::default());
        assert!(
            !crate::state::executor::default_executor_started_for_tests(),
            "App::new no debe crear el pool"
        );
        assert_eq!(
            crate::state::executor::live_process_workers_for_tests(),
            0,
            "App::new no debe levantar workers"
        );

        let drop_start = Instant::now();
        drop(app);
        assert!(
            drop_start.elapsed() < Duration::from_millis(500),
            "el Drop sin sesión abierta no bloquea"
        );
        assert!(
            !crate::state::executor::default_executor_started_for_tests(),
            "tampoco el Drop crea el pool"
        );
    }

    /// Cierre: `exiting` y `Drop` pasan por el mismo camino; el
    /// `ShutdownReport` sale una sola vez por `App`.
    #[test]
    fn shutdown_report_se_emite_una_sola_vez() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let mut app = App::new(EngineConfig::default());
        let session = app.tree.task_session().expect("sesión de la App");
        assert!(app.close_owned_task_session(), "el primer cierre informa");
        assert!(session.is_closed());
        assert!(!app.close_owned_task_session(), "el segundo no repite");
        drop(app);
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// TAREA 010-C: el cierre de la `App` retorna mientras una tarea no
    /// cooperativa sigue retenida, y una `App` nueva abre su sesión al lado del
    /// residual.
    #[test]
    fn el_cierre_no_espera_a_una_tarea_no_cooperativa() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let mut app = App::new(EngineConfig::default());
        let session = app.tree.task_session().expect("sesión de la App");
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let resource = crate::state::Resource::<u32, String>::default();
        let handle = match resource.load_cancellable_in(
            &session,
            crate::state::TaskOptions::default(),
            move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(10));
                Ok(1)
            },
        ) {
            crate::state::Admission::Accepted(handle) => handle,
            other => panic!("admisión inesperada: {other:?}"),
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea arranca");
        assert!(app.close_owned_task_session());
        assert!(
            !handle.is_finished(),
            "el cierre retornó antes de liberarla"
        );
        drop(app);

        let mut next = App::new(EngineConfig::default());
        let reopened = next.tree.task_session().expect("sesión nueva");
        assert_ne!(reopened.id(), session.id());
        assert!(!reopened.is_closed());
        release_tx.send(()).expect("liberar");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !handle.is_finished() {
            assert!(Instant::now() < deadline, "la tarea residual termina");
            std::thread::yield_now();
        }
        assert_eq!(resource.snapshot(), crate::state::ResourceState::Idle);
        assert!(next.close_owned_task_session());
        drop(next);
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// El error que se reporta es el original, no sus consecuencias.
    #[test]
    fn se_conserva_el_primer_error_fatal() {
        let mut app = App::new(EngineConfig::default());
        app.record_fatal(EngineError::DeviceLost);
        app.record_fatal(EngineError::SurfaceLost);
        assert!(matches!(app.fatal, Some(EngineError::DeviceLost)));
    }

    /// En escritorio, cerrar sigue terminando el event loop directamente.
    #[test]
    fn en_escritorio_cerrar_termina_el_loop() {
        const { assert!(EXIT_LOOP_ON_CLOSE) };
    }

    /// Un panic en un callback no sale de la frontera, conserva el error
    /// original, libera el hub y saca a la `App` de servicio.
    #[test]
    fn panic_en_un_callback_pone_la_app_en_cuarentena() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        let runtime = StateRuntime::with_hub(Arc::new(crate::state::runtime::ReactiveHub::new()));
        let destroyed = std::cell::Cell::new(false);
        let mut app = App::new(EngineConfig::default());
        app.hub_binding = Some(runtime.bind_current_thread().expect("hub libre"));
        let mut contained = ContainedApp {
            app,
            destroyed: &destroyed,
        };
        contained.run("touch", |_| panic!("callback roto"));
        assert!(contained.app.quarantined);
        assert!(
            !contained.destroyed.get(),
            "todavía hay que esperar a Destroy"
        );
        let rebound = runtime.bind_current_thread();
        assert!(
            rebound.is_ok(),
            "la siguiente generación puede ligar el hub"
        );

        contained.run_healthy("frame", |_| unreachable!("en cuarentena no se usa"));
        contained.run("exiting", |_| panic!("fallo del cierre"));
        match contained.finish() {
            Some(EngineError::Panicked(detail)) => assert_eq!(detail, "touch: callback roto"),
            other => panic!("se esperaba el panic original, no {other:?}"),
        }
    }

    /// La salida desmonta la interfaz una vez, con el árbol entero, y guarda lo
    /// que confirmen sus limpiezas.
    #[test]
    fn la_salida_desmonta_la_interfaz_y_guarda_lo_que_confirma() {
        let mut fixture = persisted_app();
        let store = fixture.store.clone();
        let veces = std::rc::Rc::new(std::cell::Cell::new(0));
        let cuenta = std::rc::Rc::clone(&veces);
        fixture.app.tree.on_teardown(move |tree| {
            assert!(tree.is_some());
            cuenta.set(cuenta.get() + 1);
            store.dispatch(|v| *v = 5);
        });
        fixture.app.persist_for_lifecycle("exiting");
        fixture.app.close_mounted_ui();
        fixture.app.close_mounted_ui();
        assert!(fixture.saved.lock().unwrap().contains(&("base", 5)));
        fixture.handles.iter_mut().for_each(|h| _ = h.detach());
        drop(fixture);
        assert_eq!(veces.get(), 1);
    }

    /// Si una limpieza falla al salir corren las demás, y lo que confirmaron se guarda
    /// antes de propagar el pánico.
    #[test]
    fn un_panico_al_desmontar_no_pierde_lo_confirmado() {
        let mut fixture = persisted_app();
        for (valor, falla) in [(7, false), (6, true), (5, false)] {
            let store = fixture.store.clone();
            fixture.app.tree.on_teardown(move |_| {
                store.dispatch(|v| *v = valor);
                assert!(!falla, "falla pedida");
            });
        }
        fixture.app.persist_for_lifecycle("exiting");
        let salio = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            fixture.app.close_mounted_ui();
        }));
        assert_eq!(
            salio.unwrap_err().downcast_ref::<&str>(),
            Some(&"falla pedida")
        );
        let ultimo = fixture.saved.lock().unwrap().clone();
        let ultimo = ultimo.iter().rev().find(|(quien, _)| *quien == "base");
        assert_eq!(ultimo, Some(&("base", 7)), "corren del último al primero");
        fixture.handles.iter_mut().for_each(|h| _ = h.detach());
    }

    /// En cuarentena el cierre corre al soltar la `App`, pero sin el árbol.
    #[test]
    fn en_cuarentena_el_cierre_no_recibe_el_arbol() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        let destroyed = std::cell::Cell::new(false);
        let visto = std::rc::Rc::new(std::cell::Cell::new(None));
        let mut app = App::new(EngineConfig::default());
        let salida = std::rc::Rc::clone(&visto);
        app.tree
            .on_teardown(move |tree| salida.set(Some(tree.is_some())));
        let mut contained = ContainedApp {
            app,
            destroyed: &destroyed,
        };
        contained.run("touch", |_| panic!("callback roto"));
        assert_eq!(visto.get(), None, "no se suelta hasta terminar el loop");
        assert!(contained.finish().is_some());
        assert_eq!(visto.get(), Some(false));
    }

    /// Panic a mitad del cierre: el teardown se completa una sola vez y la
    /// siguiente `App` arranca con normalidad.
    #[test]
    fn panic_durante_el_cierre_no_duplica_el_teardown() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let destroyed = std::cell::Cell::new(false);
        let app = App::new(EngineConfig::default());
        let session = app.tree.task_session().expect("sesión de la App");
        let mut contained = ContainedApp {
            app,
            destroyed: &destroyed,
        };
        contained.run("exiting", |app| {
            assert!(app.close_owned_task_session());
            panic!("a medias");
        });
        contained.run("exiting", App::exit_quarantined);
        assert!(session.is_closed());
        assert!(!contained.app.close_owned_task_session(), "ya informó");
        assert!(contained.finish().is_some());

        let next = App::new(EngineConfig::default());
        let reopened = next.tree.task_session().expect("sesión nueva");
        assert!(!reopened.is_closed());
        drop(next);
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// TAREA 010-C: la cuarentena cancela la sesión de tareas en el acto, sin
    /// esperar a `Destroy`, y el cierre posterior no la repite.
    #[test]
    fn la_cuarentena_cancela_las_tareas_sin_esperar() {
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let destroyed = std::cell::Cell::new(false);
        let app = App::new(EngineConfig::default());
        let session = app.tree.task_session().expect("sesión de la App");
        let mut contained = ContainedApp {
            app,
            destroyed: &destroyed,
        };
        contained.run("frame", |_| panic!("frame roto"));
        assert!(contained.app.quarantined);
        assert!(session.is_closed(), "cerrada al entrar en cuarentena");
        contained.run("exiting", App::exit_quarantined);
        assert!(!contained.app.close_owned_task_session(), "ya informó");
        assert!(contained.finish().is_some());
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// Un destructor de la app que falla al soltar el árbol también se
    /// contiene y se informa.
    #[test]
    fn panic_al_soltar_la_app_se_contiene() {
        struct Trampa;
        impl Drop for Trampa {
            fn drop(&mut self) {
                panic!("destructor");
            }
        }
        let trampa = Trampa;
        let destroyed = std::cell::Cell::new(true);
        let contained = ContainedApp {
            app: App::new(EngineConfig {
                on_resume: Some(Box::new(move || {
                    let _ = &trampa;
                })),
                ..EngineConfig::default()
            }),
            destroyed: &destroyed,
        };
        match contained.finish() {
            Some(EngineError::Panicked(detail)) => assert_eq!(detail, "drop: destructor"),
            other => panic!("se esperaba el panic del destructor, no {other:?}"),
        }
    }
}

/// Integración del puente de intents con la `App` (TAREA 012-B).
#[cfg(test)]
mod android_intent_app_tests {
    use super::*;
    use crate::android_intent::tests::{Enc, fresh_seq, test_lock};
    use crate::android_intent::{
        AndroidIntentOrigin, BridgeHandle, android_intent_diagnostics, receive_from_java,
        set_android_intent_handler,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    fn send(generation: u64, data: &str) {
        let payload = Enc::new().action("android.intent.action.VIEW").data(data);
        let _ = receive_from_java(generation, fresh_seq(), 2, Ok(payload.units()), 0);
    }

    fn app_with_bridge(generation: u64) -> App {
        let mut app = App::new(EngineConfig::default());
        app.android_intents
            .attach(BridgeHandle::install(generation, Arc::new(|| {})));
        app
    }

    /// El handler corre tras el montaje y el motor pide el frame siguiente.
    #[test]
    fn entrega_tras_montaje_y_pide_frame() {
        let _lock = test_lock();
        let mut app = app_with_bridge(201);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        set_android_intent_handler(move |_tree, event| {
            sink.borrow_mut()
                .push((event.origin(), event.intent().data().map(str::to_owned)));
        })
        .unwrap();
        send(201, "qa012b://pantalla/detalle");
        app.dirty = false;
        assert_eq!(app.drain_android_intents().delivered, 0, "sin montar");
        assert!(!app.dirty);
        app.android_intents.mark_mounted();
        assert_eq!(app.drain_android_intents().delivered, 1);
        assert!(app.dirty, "un callback entregado pide frame");
        assert_eq!(
            *seen.borrow(),
            vec![(
                AndroidIntentOrigin::New,
                Some("qa012b://pantalla/detalle".to_owned())
            )]
        );
        // Sin eventos no se pide frame.
        app.dirty = false;
        assert_eq!(app.drain_android_intents().delivered, 0);
        assert!(!app.dirty);
    }

    /// Un panic del handler pone la generación en cuarentena, cierra el
    /// puente y no corre más callbacks; la fase es `android_intent`.
    #[test]
    fn panic_del_handler_pone_la_app_en_cuarentena() {
        // La cuarentena cierra la sesión de tareas del ejecutor global.
        let _pool = crate::state::executor::test_support::pool_serial_guard();
        crate::state::executor::reset_default_executor_for_tests();
        let _lock = test_lock();
        let destroyed = std::cell::Cell::new(false);
        let mut contained = ContainedApp {
            app: app_with_bridge(202),
            destroyed: &destroyed,
        };
        let calls = Rc::new(RefCell::new(0));
        let counter = Rc::clone(&calls);
        set_android_intent_handler(move |_, _| {
            *counter.borrow_mut() += 1;
            panic!("handler roto");
        })
        .unwrap();
        contained.app.android_intents.mark_mounted();
        send(202, "qa012b://1");
        send(202, "qa012b://2");
        let before = android_intent_diagnostics();
        contained.run_healthy("android_intent", |app| {
            app.drain_android_intents();
        });
        assert!(contained.app.quarantined);
        assert_eq!(*calls.borrow(), 1);
        let after = android_intent_diagnostics();
        assert_eq!(after.dropped_closed - before.dropped_closed, 1);
        // En cuarentena no se vuelve a drenar.
        contained.run_healthy("android_intent", |app| {
            app.drain_android_intents();
        });
        assert_eq!(*calls.borrow(), 1);
        // Lo que llegue después se descarta: el router quedó vacío.
        send(202, "qa012b://3");
        assert_eq!(*calls.borrow(), 1);
        assert_eq!(Rc::strong_count(&calls), 1, "el handler se soltó");
        match contained.finish() {
            Some(EngineError::Panicked(detail)) => {
                assert_eq!(detail, "android_intent: handler roto");
            }
            other => panic!("se esperaba el panic del handler, no {other:?}"),
        }
        crate::state::executor::reset_default_executor_for_tests();
    }

    /// `exiting` cierra el puente aunque queden eventos.
    #[test]
    fn exiting_descarta_lo_pendiente() {
        let _lock = test_lock();
        let mut app = app_with_bridge(203);
        set_android_intent_handler(|_, _| panic!("no debe correr")).unwrap();
        send(203, "qa012b://pendiente");
        let before = android_intent_diagnostics();
        assert_eq!(app.android_intents.shutdown(), 1);
        assert_eq!(
            android_intent_diagnostics().dropped_closed - before.dropped_closed,
            1
        );
        app.android_intents.mark_mounted();
        assert_eq!(app.drain_android_intents().delivered, 0);
    }

    /// Consumidor existente: un literal de `EngineConfig` con TODOS los
    /// campos sigue compilando (el puente no agregó campos).
    #[test]
    fn engine_config_no_cambia_de_forma() {
        let config = EngineConfig {
            title: String::new(),
            clear_color: [0.0; 4],
            system_bar_style: crate::SystemBarStyle::Auto,
            android_window_policy: None,
            build_ui: None,
            on_frame: None,
            on_resume: None,
            on_post_layout: None,
            on_ime: None,
            semantics: None,
        };
        assert!(config.is_valid());
    }
}

/// Sincronización del teclado virtual con Android (P075).
#[cfg(test)]
#[path = "app_ime_tests.rs"]
mod ime_tests;

/// Teclado cerrado por el usuario y ciclo de vida (P077).
#[cfg(test)]
#[path = "app_keyboard_intent_tests.rs"]
mod keyboard_intent_tests;

/// Reposo del event loop y superficie ausente (P080).
#[cfg(test)]
#[path = "app_idle_tests.rs"]
mod idle_tests;
