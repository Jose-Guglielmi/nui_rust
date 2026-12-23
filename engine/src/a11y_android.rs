//! Puente de accesibilidad (TalkBack) en Android mediante `accesskit_android`.
//!
//! Este módulo conecta el árbol de accesibilidad del motor (AccessKit) con la
//! capa de accesibilidad de Android **sin escribir código Java** y **sin tocar
//! la clase de la vista anfitriona**. Lo hace `InjectingAdapter`: inyecta un
//! `View.AccessibilityDelegate`, un `AccessibilityNodeProvider` y un
//! `OnHoverListener` (exploración por tacto de TalkBack) en cualquier `View`
//! existente.
//!
//! # Activación
//!
//! El módulo sólo existe cuando se cumplen **las dos** condiciones:
//!
//! * `target_os = "android"`;
//! * la feature `a11y-android` está activada.
//!
//! Es decir, se compila con:
//!
//! ```text
//! cargo build --target aarch64-linux-android --features a11y-android
//! ```
//!
//! Cuando la feature está apagada el módulo no se compila en absoluto (la
//! declaración `cfg` vive en `lib.rs`), así que no deja código muerto en los
//! builds de escritorio ni en los builds Android sin accesibilidad.
//!
//! El runner instala el adaptador automáticamente al habilitar
//! `a11y-android`, después de crear la ventana y montar la UI. Los cambios se
//! publican desde el frame y las acciones se reenvían al event loop para
//! ejecutarse en el hilo UI.
//!
//! # Contrato con `semantics`
//!
//! El `TreeUpdate` que se entrega aquí lo construye
//! `engine::semantics::project_semantics(tree, &store)`. Este módulo **no**
//! interpreta ni reescribe el árbol: lo entrega tal cual a AccessKit. Por
//! tanto, la responsabilidad de que el `TreeUpdate` lleve un árbol completo
//! (campo `tree: Some(TreeInfo)`) y de que los `NodeId` correspondan al mapeo
//! estable `NodeId ↔ WidgetId` documentado en `semantics.rs` es del llamador.
//!
//! # Coordenadas: píxeles **físicos**
//!
//! `accesskit_android` **no** aplica ninguna escala a los bounds del árbol:
//! los envía a `AccessibilityNodeInfo` tal cual, y la plataforma Android
//! espera **píxeles físicos** relativos al origen de la vista anfitriona
//! (la `NativeContentView`, que ocupa el área de contenido del viewport).
//!
//! El motor trabaja en píxeles lógicos (`scale_factor` de la ventana), así que
//! el llamador debe convertir antes de proyectar:
//!
//! ```text
//! x_px = round(x_logico * scale_factor)
//! y_px = round(y_logico * scale_factor)
//! ancho_px = round(ancho_logico * scale_factor)
//! alto_px  = round(alto_logico * scale_factor)
//! ```
//!
//! [`to_physical`] implementa exactamente esa conversión para los cuatro
//! componentes de un rectángulo y es la única pieza de este módulo que se
//! puede probar sin dispositivo.
//!
//! # Vista anfitriona
//!
//! [`host_view`] intenta, en este orden:
//!
//! 1. El campo `mNativeContentView` de `android.app.NativeActivity`, que es la
//!    `View` hoja que contiene el `SurfaceView` del motor y es el anfitrión
//!    ideal (no hay `ViewGroup` de por medio que desplace coordenadas).
//! 2. `activity.getWindow().getDecorView()` como *fallback* robusto (siempre
//!    existe), aunque sus coordenadas incluyen el marco de la ventana.
//!
//! **Riesgo conocido:** el nombre y el descriptor del campo
//! `mNativeContentView` son un detalle interno de AOSP y **pueden cambiar
//! entre niveles de API (26–35)**. Por eso la búsqueda prueba dos descriptores
//! (`NativeActivity$NativeContentView` y `android/view/View`) y cae al
//! `decorView` ante cualquier fallo. Si ni siquiera el *fallback* funciona, se
//! devuelve `None` y la app sigue funcionando sin accesibilidad.
//!
//! # Estado pre-1.0 de `accesskit_android`
//!
//! `accesskit_android 0.9.1` todavía no es una API estable. Limitaciones
//! conocidas que afectan a este módulo (se documentan para que QA no las
//! reporte como bugs propios):
//!
//! * **Doble anuncio** de algunos nodos por parte de TalkBack:
//!   <https://github.com/AccessKit/accesskit/issues/844>.
//! * **Pérdida de foco** al actualizar el árbol:
//!   <https://github.com/AccessKit/accesskit/issues/845>.
//! * El pegamento Java se embebe como `.dex` (feature `embedded-dex`) y se
//!   carga con `InMemoryDexClassLoader`, que requiere **API 26+** — coincide
//!   con el `minSdk` del proyecto, así que no hay que subir el mínimo.
//! * `InjectingAdapter::new` hace `unwrap()` en varios puntos internos (por
//!   ejemplo, si la vista anfitriona **ya tiene** un
//!   `AccessibilityDelegate`, o si el `post()` a la UI falla). Un fallo de
//!   esas condiciones se manifiesta como un pánico en el hilo de UI, no como
//!   un `Err`: instalar una sola vez y con la vista ya adjunta.
//!
//! # `jni` duplicada en el APK (aceptado)
//!
//! El motor usa `jni 0.22` (`android_insets`), pero `accesskit_android 0.9.1`
//! depende de `jni 0.21.1`. Ambos crates son Rust puro (no arrastran código C
//! duplicado), sólo añaden tamaño de código; se acepta la duplicación porque
//! forzar una versión común obligaría a parchear la dependencia. Por eso este
//! módulo importa `JNIEnv`/`JavaVM`/`JObject` desde el **re-export**
//! `accesskit_android::jni` (0.21) y construye su propia `JavaVM` a partir de
//! los punteros crudos de `AndroidApp`, que son ABI-compatibles.
//!
//! # Versión de `accesskit` (importante)
//!
//! `accesskit_android 0.9.1` depende de `accesskit ^0.25.2`. La dependencia
//! directa `accesskit` del motor **debe** resolver a la misma versión
//! (`0.25.x`): si Cargo unificara a otra *major*/*minor* incompatible, existirían
//! dos crates `accesskit` distintos y los `TreeUpdate`/handlers de este módulo
//! no serían los mismos tipos que espera `InjectingAdapter` (error de tipos en
//! compilación, no en runtime).
//!
//! # Hilo
//!
//! Tanto [`AndroidA11y::install`] como [`AndroidA11y::update`] se llaman
//! **sólo desde el hilo del event loop** (el mismo que usa
//! `crate::android_insets::InsetsReader`). `InjectingAdapter` se encarga de
//! publicar los cambios en el hilo de UI de Android de forma asíncrona; sus
//! métodos públicos declaran que pueden llamarse desde cualquier hilo, pero
//! aquí no se necesita.
//!
//! # Acciones
//!
//! Click, foco, valor textual y desplazamiento se reenvían al event loop.
//! `App` resuelve `NodeId → WidgetId` y llama al dispatcher del árbol en el
//! hilo UI.
//!
//! # Tests
//!
//! Las piezas JNI y el adaptador necesitan una JVM y un dispositivo/emulador
//! Android: no hay tests *headless* posibles. Además, al compilarse este
//! módulo únicamente con `target_os = "android"` + feature, ni siquiera los
//! tests de la parte pura corren en un `cargo test` de escritorio. Lo único
//! probado en `#[cfg(test)]` (en builds de test para Android) es
//! [`to_physical`]. La validación real es manual con TalkBack en dispositivo
//! (QA).

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use accesskit_android::InjectingAdapter;
use accesskit_android::jni::errors::Error as JniError;
use accesskit_android::jni::objects::JObject;
use accesskit_android::jni::{JNIEnv, JavaVM};

/// Nombre del campo de `android.app.NativeActivity` que expone la vista que
/// contiene el `SurfaceView` nativo.
const NATIVE_CONTENT_VIEW_FIELD: &str = "mNativeContentView";

/// Descriptores JNI aceptados para [`NATIVE_CONTENT_VIEW_FIELD`], en orden.
///
/// El tipo declarado del campo ha sido
/// `NativeActivity$NativeContentView` en las versiones de AOSP verificadas,
/// pero al ser un detalle interno podría declararse como `View` en otra API;
/// `GetFieldID` exige el descriptor exacto, así que se prueban ambos.
const NATIVE_CONTENT_VIEW_SIGNATURES: [&str; 2] = [
    "Landroid/app/NativeActivity$NativeContentView;",
    "Landroid/view/View;",
];

/// Instalación de accesibilidad Android activa.
///
/// Se crea con [`AndroidA11y::install`] y se mantiene vivo mientras la
/// `Activity` exista. Al soltarse desinstala el delegado inyectado (comportamiento
/// del `Drop` de `InjectingAdapter`).
#[derive(Debug)]
pub struct AndroidA11y {
    /// Adaptador de AccessKit que inyecta el delegado en la vista.
    adapter: InjectingAdapter,
    /// Último `TreeUpdate` conocido, compartido con el `ActivationHandler`.
    ///
    /// Se usa `Arc<Mutex<…>>` (y no `Rc<RefCell<…>>`) porque los handlers de
    /// `accesskit_android` exigen `Send`: pueden invocarse desde el hilo de UI
    /// de Android, no sólo desde el hilo del event loop.
    shared: Arc<Mutex<Option<TreeUpdate>>>,
}

impl AndroidA11y {
    /// Instala el delegado de accesibilidad en la vista anfitriona de la
    /// `Activity`.
    ///
    /// * `vm_ptr` — puntero a la `JavaVM` del proceso
    ///   (`AndroidApp::vm_as_ptr()`).
    /// * `activity_ptr` — referencia global JNI de la `Activity`
    ///   (`AndroidApp::activity_as_ptr()`).
    /// * `initial` — árbol de accesibilidad inicial **completo** (debe llevar
    ///   `tree: Some(…)`), calculado por el llamador con
    ///   `engine::semantics::project_semantics`. Sus bounds deben estar en
    ///   píxeles físicos (ver [`to_physical`]).
    ///
    /// Devuelve `None` de forma elegante si:
    ///
    /// * alguno de los punteros es nulo;
    /// * el hilo no se puede adjuntar a la JVM;
    /// * no se encuentra ninguna vista anfitriona (ni el campo interno ni el
    ///   `decorView`);
    /// * `initial` no contiene un árbol completo (`tree: None`), porque
    ///   AccessKit necesita un `TreeInfo` para inicializar el adaptador.
    ///
    /// El primer fallo se registra en `stderr` (visible en `logcat`); la app
    /// continúa sin accesibilidad.
    ///
    /// # Seguridad de los punteros
    ///
    /// Aunque la función es segura, el llamador debe pasar punteros válidos y
    /// vivos durante la llamada: los mismos que entrega `AndroidApp` y que
    /// `android-activity` mantiene mientras viva la `Activity`. Si se pasan
    /// punteros colgantes el comportamiento es indefinido (no hay forma de
    /// validarlos desde Rust).
    pub fn install(
        vm_ptr: *mut c_void,
        activity_ptr: *mut c_void,
        initial: TreeUpdate,
        proxy: winit::event_loop::EventLoopProxy<crate::app::EngineEvent>,
    ) -> Option<Self> {
        if vm_ptr.is_null() || activity_ptr.is_null() {
            warn("la AndroidApp entregó punteros JNI nulos; accesibilidad desactivada");
            return None;
        }
        let initial = complete_initial_update(initial);

        // SAFETY: `vm_ptr` procede de `AndroidApp::vm_as_ptr()`, que apunta a
        // la `JavaVM` real del proceso. `from_raw` sólo hace un chequeo de
        // nulo y guarda el puntero (no crea ni destruye la JVM).
        let vm = match unsafe { JavaVM::from_raw(vm_ptr.cast()) } {
            Ok(vm) => vm,
            Err(err) => {
                warn(&format!("no se pudo obtener la JavaVM: {err}"));
                return None;
            }
        };

        // Se adjunta de forma permanente, igual que `InsetsReader::read`:
        // los updates siguientes se harán desde este mismo hilo y el coste de
        // adjuntar sólo se paga una vez.
        let mut env = match vm.attach_current_thread_permanently() {
            Ok(env) => env,
            Err(err) => {
                warn(&format!("no se pudo adjuntar el hilo a la JVM: {err}"));
                return None;
            }
        };

        let shared = Arc::new(Mutex::new(Some(initial)));
        let activation = TreeSource {
            shared: Arc::clone(&shared),
        };
        let action = ProxyActionHandler { proxy };

        // `with_local_frame` libera al salir todas las referencias locales
        // creadas al resolver la Activity y la vista anfitriona (el adaptador
        // se queda sólo con una weak global de la vista).
        let adapter: Result<InjectingAdapter, JniError> = env.with_local_frame(8, |env| {
            // SAFETY: `activity_ptr` es la referencia global de la
            // `Activity` que da `AndroidApp::activity_as_ptr()`.
            // `JObject` no borra la referencia al soltar, así que no hay
            // doble liberación; se usa dentro del frame local.
            let activity = unsafe { JObject::from_raw(activity_ptr.cast()) };
            let host = host_view(env, &activity)
                .ok_or(JniError::NullPtr("vista anfitriona de accesibilidad"))?;
            Ok(InjectingAdapter::new(&mut *env, &host, activation, action))
        });

        match adapter {
            Ok(adapter) => Some(Self { adapter, shared }),
            Err(err) => {
                warn(&format!(
                    "no se pudo instalar el adaptador de accesibilidad: {err}"
                ));
                None
            }
        }
    }

    /// Publica un nuevo árbol de accesibilidad.
    ///
    /// Guarda el update como el último conocido (para que una activación
    /// posterior del lector de pantalla tenga algo que servir) y lo aplica al
    /// adaptador **si el árbol ya fue activado** por TalkBack; si aún no lo
    /// fue, `accesskit_android` lo descarta y el cambio se servirá en la
    /// activación (por eso el update debe ser un árbol completo, ver
    /// [`AndroidA11y::install`]).
    ///
    /// Se llama sólo desde el hilo del event loop. Los bounds deben venir ya
    /// en píxeles físicos (ver [`to_physical`]).
    pub fn update(&mut self, update: TreeUpdate) {
        self.store(&update);
        self.adapter.update_if_active(move || update);
    }

    /// Guarda el update como último conocido, tolerando un mutex envenenado.
    ///
    /// Un pánico de un handler con el lock tomado no debe impedir actualizar
    /// el árbol: se recupera el contenido con `into_inner`.
    fn store(&self, update: &TreeUpdate) {
        let mut guard = match self.shared.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = Some(update.clone());
    }
}

/// `ActivationHandler` v1: sirve el último `TreeUpdate` conocido.
///
/// No sintetiza ni proyecta nada: el llamador ya calculó el árbol con
/// `engine::semantics::project_semantics`. Si todavía no hay update, devuelve
/// `None` y AccessKit sirve su árbol de *placeholder* hasta el siguiente.
struct TreeSource {
    /// Último árbol conocido, compartido con [`AndroidA11y`].
    shared: Arc<Mutex<Option<TreeUpdate>>>,
}

impl ActivationHandler for TreeSource {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        match catch_unwind(AssertUnwindSafe(|| {
            let guard = match self.shared.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.clone()
        })) {
            Ok(Some(update)) => Some(complete_initial_update(update)),
            Ok(None) => {
                warn("sin árbol publicado al activar; se sirve un árbol Window mínimo");
                Some(crate::semantics::empty_tree_update())
            }
            Err(_) => {
                warn("panic al solicitar el árbol inicial; se sirve un árbol Window mínimo");
                Some(crate::semantics::empty_tree_update())
            }
        }
    }
}

/// Reenvía acciones al event loop; toda mutación del árbol ocurre en el hilo UI.
struct ProxyActionHandler {
    proxy: winit::event_loop::EventLoopProxy<crate::app::EngineEvent>,
}

impl ActionHandler for ProxyActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        if catch_unwind(AssertUnwindSafe(|| {
            let _ = self
                .proxy
                .send_event(crate::app::EngineEvent::AndroidA11yAction(request));
        }))
        .is_err()
        {
            warn("panic al reenviar una acción de accesibilidad; acción ignorada");
        }
    }
}

/// Garantiza el contrato requerido por `accesskit_consumer::Tree::new`.
fn complete_initial_update(update: TreeUpdate) -> TreeUpdate {
    let root = update.tree.as_ref().map(|tree| tree.root);
    let root_present = root.is_some_and(|root| update.nodes.iter().any(|(id, _)| *id == root));
    let focus_present = update.nodes.iter().any(|(id, _)| *id == update.focus);
    let children_present = update.nodes.iter().all(|(_, node)| {
        node.children()
            .iter()
            .all(|child| update.nodes.iter().any(|(id, _)| id == child))
    });
    if root_present && focus_present && children_present {
        update
    } else {
        warn("árbol inicial incompleto o inconsistente; se sustituye por un árbol Window mínimo");
        crate::semantics::empty_tree_update()
    }
}

/// Obtiene la vista anfitriona sobre la que inyectar el delegado.
///
/// Intenta primero el campo interno `mNativeContentView` de
/// `android.app.NativeActivity` (con los dos descriptores de
/// [`NATIVE_CONTENT_VIEW_SIGNATURES`]) y cae a
/// `activity.getWindow().getDecorView()`.
///
/// Devuelve `None` si ninguna de las dos rutas produce una vista no nula.
/// Cualquier excepción Java pendiente se limpia antes de intentar la
/// siguiente ruta, porque una excepción pendiente invalidaría las llamadas
/// JNI posteriores.
fn host_view<'local>(env: &mut JNIEnv<'local>, activity: &JObject<'_>) -> Option<JObject<'local>> {
    let view = host_view_candidates(env, activity);
    if view.is_none() {
        // Ninguna ruta funcionó: puede haber quedado una excepción Java
        // pendiente de `getWindow`/`getDecorView`. No debe escapar del
        // `install`: envenenaría las llamadas JNI posteriores del motor.
        clear_pending_exception(env);
    }
    view
}

/// Implementación de [`host_view`] sin el saneamiento final de excepciones.
fn host_view_candidates<'local>(
    env: &mut JNIEnv<'local>,
    activity: &JObject<'_>,
) -> Option<JObject<'local>> {
    // Se pasa la referencia global a una local del frame actual para que el
    // ciclo de vida quede atado al `with_local_frame` del llamador.
    let activity = env.new_local_ref(activity).ok()?;

    for signature in NATIVE_CONTENT_VIEW_SIGNATURES {
        match env.get_field(&activity, NATIVE_CONTENT_VIEW_FIELD, signature) {
            Ok(value) => match value.l() {
                Ok(view) if !view.is_null() => return Some(view),
                Ok(_) => {}
                Err(_) => clear_pending_exception(env),
            },
            // Campo ausente o con otro descriptor en esta API: se prueba el
            // siguiente y, si no, el decorView.
            Err(_) => clear_pending_exception(env),
        }
    }

    let window = env
        .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])
        .ok()?
        .l()
        .ok()?;
    if window.is_null() {
        return None;
    }

    let decor = env
        .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])
        .ok()?
        .l()
        .ok()?;
    if decor.is_null() { None } else { Some(decor) }
}

/// Limpia una excepción Java pendiente, si la hay.
///
/// Sin esto, un `FindClass`/`GetFieldID` fallido (campo inexistente en esa
/// API) dejaría la excepción viva y la siguiente llamada JNI fallaría.
fn clear_pending_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

/// Convierte bounds lógicos a píxeles físicos para AccessKit en Android.
///
/// Aplica la fórmula del [módulo](self):
///
/// ```text
/// fisico = round(logico * scale_factor)
/// ```
///
/// componente a componente, en orden `[x0, y0, x1, y1]` (o
/// `[x, y, ancho, alto]`: la función es agnóstica al significado, sólo escala).
///
/// Si `scale_factor` no es finito o no es positivo (ventana minimizada,
/// factor corrupto), devuelve los bounds sin tocar en vez de producir
/// `NaN`/`infinito`.
pub fn to_physical(bounds: [f64; 4], scale_factor: f64) -> [f64; 4] {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return bounds;
    }
    [
        (bounds[0] * scale_factor).round(),
        (bounds[1] * scale_factor).round(),
        (bounds[2] * scale_factor).round(),
        (bounds[3] * scale_factor).round(),
    ]
}

/// Registra un aviso de accesibilidad en `stderr` (visible en `logcat`).
fn warn(message: &str) {
    eprintln!("[engine/a11y_android] {message}");
}

#[cfg(test)]
mod tests {
    use super::to_physical;

    #[test]
    fn to_physical_escala_y_redondea() {
        assert_eq!(
            to_physical([0.0, 10.0, 100.5, 200.25], 2.0),
            [0.0, 20.0, 201.0, 401.0]
        );
        assert_eq!(to_physical([1.5, 2.5, 3.5, 4.5], 1.5), [2.0, 4.0, 5.0, 7.0]);
    }

    #[test]
    fn to_physical_con_escala_uno_es_identidad() {
        let bounds = [1.25, 2.75, 30.5, 40.125];
        assert_eq!(to_physical(bounds, 1.0), bounds);
    }

    #[test]
    fn to_physical_ignora_escala_invalida() {
        let bounds = [1.0, 2.0, 3.0, 4.0];
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(to_physical(bounds, scale), bounds, "escala {scale}");
        }
    }
}
