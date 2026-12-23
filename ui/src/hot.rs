//! Registro de vistas montadas y aplicación de hot reload (tanda 2a).
//!
//! La macro [`crate::view`] registra en tiempo de ejecución, SOLO en builds de
//! debug, el estado necesario para reconciliar una vista ya montada con una IR
//! nueva sin remontarla entera: la IR vigente, el mapa `key → WidgetId`, las
//! referencias `bind(nombre)` y `action(nombre)` ya resueltas por la expansión,
//! y el [`Scope`] dueño de los nodos.
//!
//! [`apply`] decodifica la IR nueva, la valida COMPLETA contra el registro
//! (todo `bind`/`action` debe existir y la IR debe ser válida) y solo entonces
//! muta el árbol. Un fallo devuelve [`HotError::NeedsRebuild`] sin tocar nada:
//! la aplicación debe remontar la vista.
//!
//! En release todo esto es un no-op: [`register_view`] no retiene nada y
//! [`apply`] reporta que hace falta remontar. El módulo existe para que la
//! macro pueda referenciarlo mediante `cfg(debug_assertions)`.

use std::any::Any;
use std::fmt;
#[cfg(all(debug_assertions, target_os = "android"))]
use std::process::Command;
#[cfg(debug_assertions)]
use std::{
    collections::VecDeque,
    io::{BufRead, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use engine::state::Signal;
#[cfg(debug_assertions)]
use engine::state::Subscription;
#[cfg(debug_assertions)]
use engine::taffy::{AlignItems, JustifyContent};
use engine::taffy::{Dimension, LengthPercentage, LengthPercentageAuto, Rect, Size};
use engine::tree::TreeId;
use engine::tree::{Border, Paint, WidgetId, WidgetTree};
#[cfg(debug_assertions)]
pub use ui_view::ViewChild;
pub use ui_view::ViewNode;
pub use ui_view::{Kind, PropName, Value};
#[cfg(debug_assertions)]
use ui_view::{decode, diff};

use crate::{ContextStore, Scope};

/// Props IR recibidas por un constructor de componente durante hot reload.
#[cfg(debug_assertions)]
pub type HotProps = [(String, Value)];

/// Señal local de una instancia de componente, retenida solo en debug para
/// poder reutilizarla por índice cuando se vuelven a evaluar sus props.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub struct HotLocalSignal {
    type_id: std::any::TypeId,
    value: std::sync::Arc<dyn Any + Send + Sync>,
    /// Instancia montada a mano que la creó; vacío para el propio componente.
    group: std::rc::Rc<str>,
}

#[cfg(debug_assertions)]
impl HotLocalSignal {
    fn new<T>(signal: Signal<T>, group: std::rc::Rc<str>) -> Self
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        Self {
            type_id: std::any::TypeId::of::<Signal<T>>(),
            value: std::sync::Arc::new(signal),
            group,
        }
    }

    fn signal<T>(&self) -> Option<Signal<T>>
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        (self.type_id == std::any::TypeId::of::<Signal<T>>())
            .then(|| self.value.downcast_ref::<Signal<T>>().cloned())
            .flatten()
    }
}

/// Señales de una construcción, agrupadas por la instancia que las creó. El
/// índice de una señal solo tiene sentido dentro de su grupo.
#[cfg(debug_assertions)]
#[derive(Default)]
struct ComponentSignalFrame {
    expected: Option<std::collections::HashMap<std::rc::Rc<str>, Vec<HotLocalSignal>>>,
    captured: Vec<HotLocalSignal>,
    /// Grupos abiertos, del componente hacia adentro.
    groups: Vec<std::rc::Rc<str>>,
    /// Señales ya creadas en cada grupo de esta construcción.
    counts: std::collections::HashMap<std::rc::Rc<str>, usize>,
    mismatch: Option<String>,
}

#[cfg(debug_assertions)]
impl ComponentSignalFrame {
    fn mismatch(&mut self, reason: impl FnOnce() -> String) {
        if self.mismatch.is_none() {
            self.mismatch = Some(reason());
        }
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static COMPONENT_SIGNAL_FRAMES: std::cell::RefCell<Vec<ComponentSignalFrame>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Cierra el grupo aunque el montaje entre en pánico.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub struct SignalGroup {
    open: bool,
}

#[cfg(debug_assertions)]
impl Drop for SignalGroup {
    fn drop(&mut self) {
        if self.open {
            COMPONENT_SIGNAL_FRAMES.with(|frames| {
                if let Some(frame) = frames.borrow_mut().last_mut() {
                    frame.groups.pop();
                }
            });
        }
    }
}

/// Grupo de una instancia con clave explícita ([`crate::UiContext::with_key`]).
#[cfg(debug_assertions)]
pub(crate) fn keyed_signal_group(key: &str) -> SignalGroup {
    open_signal_group(format!("k:{key:?}"))
}

/// Grupo de un componente montado a mano, fuera de `view!`: no tiene `key`.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn component_signal_group(name: &str) -> SignalGroup {
    open_signal_group(format!("c:{name}"))
}

#[cfg(debug_assertions)]
fn open_signal_group(segment: String) -> SignalGroup {
    COMPONENT_SIGNAL_FRAMES.with(|frames| {
        let mut frames = frames.borrow_mut();
        let Some(frame) = frames.last_mut() else {
            return SignalGroup { open: false };
        };
        let parent = frame.groups.last().map_or("", |group| &**group);
        let group: std::rc::Rc<str> = format!("{parent}/{segment}").into();
        // Dos instancias con el mismo nombre solo se distinguen por el orden,
        // que pudo cambiar: ninguna puede reclamar las señales anteriores.
        if frame.counts.contains_key(&group) {
            frame.mismatch(|| format!("varias instancias comparten la clave {segment}"));
        }
        frame.counts.insert(group.clone(), 0);
        frame.groups.push(group);
        SignalGroup { open: true }
    })
}

/// Crea una señal local de componente y, en debug, reutiliza la señal anterior
/// en el mismo índice cuando conserva exactamente el mismo tipo.
#[doc(hidden)]
#[inline]
pub fn component_local_signal<T>(initial: T) -> Signal<T>
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    #[cfg(debug_assertions)]
    {
        let has_frame = COMPONENT_SIGNAL_FRAMES.with(|frames| !frames.borrow().is_empty());
        if !has_frame {
            return Signal::new(initial);
        }
        COMPONENT_SIGNAL_FRAMES.with(|frames| {
            let mut frames = frames.borrow_mut();
            let frame = frames
                .last_mut()
                .expect("se comprobó el marco de señales del componente");
            let group = frame.groups.last().cloned().unwrap_or_default();
            let count = frame.counts.entry(group.clone()).or_default();
            let index = *count;
            *count += 1;
            let previous = frame
                .expected
                .as_ref()
                .and_then(|groups| groups.get(&group))
                .and_then(|signals| signals.get(index));
            let signal = match previous.and_then(HotLocalSignal::signal::<T>) {
                // Reconstruir un componente no traslada un secreto: la señal
                // sensible vuelve a nacer con su valor de construcción.
                Some(signal) if signal.is_sensitive() => Signal::new(initial),
                Some(signal) => signal,
                None => {
                    if previous.is_some() {
                        frame.mismatch(|| {
                            format!("cambió el tipo de la señal local en el índice {index}")
                        });
                    }
                    Signal::new(initial)
                }
            };
            frame
                .captured
                .push(HotLocalSignal::new(signal.clone(), group));
            signal
        })
    }
    #[cfg(not(debug_assertions))]
    {
        Signal::new(initial)
    }
}

/// Ejecuta el constructor de un componente mientras registra las señales
/// locales creadas por la expansión de `#[ui::component]`.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn capture_component_signals<R>(
    previous: Option<&[HotLocalSignal]>,
    construct: impl FnOnce() -> R,
) -> (R, Vec<HotLocalSignal>, Option<String>) {
    struct PopFrame;
    impl Drop for PopFrame {
        fn drop(&mut self) {
            COMPONENT_SIGNAL_FRAMES.with(|frames| {
                frames.borrow_mut().pop();
            });
        }
    }

    let expected = previous.map(|signals| {
        let mut groups = std::collections::HashMap::<_, Vec<_>>::new();
        for signal in signals {
            groups
                .entry(signal.group.clone())
                .or_default()
                .push(signal.clone());
        }
        groups
    });
    COMPONENT_SIGNAL_FRAMES.with(|frames| {
        frames.borrow_mut().push(ComponentSignalFrame {
            expected,
            ..ComponentSignalFrame::default()
        });
    });
    let guard = PopFrame;
    let result = construct();
    let frame = COMPONENT_SIGNAL_FRAMES.with(|frames| {
        frames
            .borrow_mut()
            .pop()
            .expect("el marco de señales de componente debe existir")
    });
    std::mem::forget(guard);
    // Sin señales anteriores no hay nada que pueda no coincidir.
    let Some(expected) = frame.expected else {
        return (result, frame.captured, None);
    };
    let mismatch = frame.mismatch.or_else(|| {
        // Un grupo con clave puede aparecer o desaparecer entero; el propio
        // componente y los grupos que siguen deben coincidir.
        let own = std::rc::Rc::<str>::default();
        frame
            .counts
            .iter()
            .map(|(group, count)| (group, *count))
            .chain((!frame.counts.contains_key(&own)).then_some((&own, 0)))
            .find_map(|(group, count)| {
                let before = expected.get(group).map_or(0, Vec::len);
                let comparable = group.is_empty() || expected.contains_key(group);
                (comparable && before != count)
                    .then(|| format!("cambió la cantidad de señales locales ({before} → {count})"))
            })
    });
    (result, frame.captured, mismatch)
}

/// Conversión permitida desde literales de la IR a props tipadas.
#[cfg(debug_assertions)]
pub trait FromHotValue: Sized {
    /// Convierte un literal compatible o devuelve `None`.
    fn from_hot_value(value: &Value) -> Option<Self>;
}

#[cfg(debug_assertions)]
impl FromHotValue for String {
    fn from_hot_value(value: &Value) -> Option<Self> {
        if let Value::Str(value) = value {
            Some(value.clone())
        } else {
            None
        }
    }
}
#[cfg(debug_assertions)]
impl FromHotValue for &'static str {
    fn from_hot_value(value: &Value) -> Option<Self> {
        if let Value::Str(value) = value {
            Some(Box::leak(value.clone().into_boxed_str()))
        } else {
            None
        }
    }
}
#[cfg(debug_assertions)]
impl FromHotValue for bool {
    fn from_hot_value(value: &Value) -> Option<Self> {
        if let Value::Bool(value) = value {
            Some(*value)
        } else {
            None
        }
    }
}
#[cfg(debug_assertions)]
macro_rules! hot_int {
    ($($ty:ty),* $(,)?) => {$(
        impl FromHotValue for $ty {
            fn from_hot_value(value: &Value) -> Option<Self> {
                if let Value::Num(value) = value {
                    if value.is_finite() && value.fract() == 0.0
                        && *value >= <$ty>::MIN as f64 && *value <= <$ty>::MAX as f64
                    { Some(*value as $ty) } else { None }
                } else { None }
            }
        }
    )*};
}
#[cfg(debug_assertions)]
hot_int!(i32, i64, u32, usize);
#[cfg(debug_assertions)]
impl FromHotValue for f32 {
    fn from_hot_value(value: &Value) -> Option<Self> {
        if let Value::Num(value) = value {
            Some(*value as f32)
        } else {
            None
        }
    }
}
#[cfg(debug_assertions)]
impl FromHotValue for f64 {
    fn from_hot_value(value: &Value) -> Option<Self> {
        if let Value::Num(value) = value {
            Some(*value)
        } else {
            None
        }
    }
}
#[cfg(debug_assertions)]
impl<T: FromHotValue> FromHotValue for Option<T> {
    fn from_hot_value(value: &Value) -> Option<Self> {
        T::from_hot_value(value).map(Some)
    }
}

#[cfg(debug_assertions)]
/// Constructor type-erased para remontar una instancia compilada.
#[cfg(debug_assertions)]
pub type HotComponentCtor =
    for<'a> fn(
        &mut crate::UiContext<'a>,
        &HotProps,
        Option<&[HotLocalSignal]>,
    ) -> Result<(WidgetId, Vec<HotLocalSignal>, Option<String>), String>;
/// Validador de tipos y presencia de props de una instancia.
#[cfg(debug_assertions)]
pub type HotComponentValidate = fn(&HotProps) -> Result<(), String>;

/// Produce un error de conversión para tipos de props que no soportamos aún.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn unsupported_hot_prop<T>(name: &str) -> Result<T, String> {
    Err(format!(
        "prop {name:?} tiene tipo no soportado para hot reload"
    ))
}

#[cfg(debug_assertions)]
thread_local! {
    static HOT_COMPONENTS: std::cell::RefCell<std::collections::HashMap<String, (HotComponentCtor, HotComponentValidate)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn register_component_constructor(
    name: &'static str,
    ctor: HotComponentCtor,
    validate: HotComponentValidate,
) {
    HOT_COMPONENTS.with(|constructors| {
        constructors
            .borrow_mut()
            .insert(name.to_owned(), (ctor, validate));
    });
}

#[cfg(debug_assertions)]
fn component_constructor(name: &str) -> Option<(HotComponentCtor, HotComponentValidate)> {
    HOT_COMPONENTS.with(|constructors| constructors.borrow().get(name).copied())
}

pub use crate::hot_state::{HotCodec, keep, keep_auto, keep_auto_with_legacy_key, keep_with};

#[cfg(debug_assertions)]
#[doc(hidden)]
pub use crate::hot_state::registered_for_test;

/// Protege una señal de un editor `secure`/`sensitive` antes de que cualquier
/// autocaptura de la misma vista pueda restaurarla (uso interno de `view!`).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use crate::hot_state::{keep_auto_with_legacy_key_in, protect_auto, protect_auto_in};

/// Marca como sensibles las identidades `vista:bind` recibidas de `nui dev`.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use crate::hot_state::protect_identities;

/// Aplica la lista de un SAVE: identidades sensibles y alcances sin verificar.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use crate::hot_state::protect_save;

#[doc(hidden)]
pub fn save_kept_state() -> usize {
    crate::hot_state::save_snapshot()
}

#[doc(hidden)]
pub fn reset_kept_state_for_test() {
    crate::hot_state::reset_for_test()
}

/// Snapshot visual capturado una sola vez, inmediatamente después del montaje.
#[derive(Clone)]
struct BaseStyle {
    style: engine::taffy::Style,
    paint: Paint,
    radius: Option<f32>,
    border: Option<Border>,
    opacity: Option<f32>,
}

type CheckboxRegistry = std::collections::HashMap<
    (TreeId, WidgetId),
    std::rc::Rc<std::cell::RefCell<crate::controls::checkbox::CheckboxHandle>>,
>;
type ImageRegistry = std::collections::HashMap<
    (TreeId, WidgetId),
    std::rc::Rc<std::cell::RefCell<crate::image::ImageHandle>>,
>;

thread_local! {
    static VIEW_BASE_STYLES: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), BaseStyle>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static LIVE_CHECKBOXES: std::cell::RefCell<CheckboxRegistry> =
        std::cell::RefCell::new(CheckboxRegistry::new());
    static LIVE_IMAGES: std::cell::RefCell<ImageRegistry> =
        std::cell::RefCell::new(ImageRegistry::new());
}

#[cfg(debug_assertions)]
thread_local! {
    static LIVE_SWITCHES: std::cell::RefCell<std::collections::HashMap<
        (TreeId, WidgetId),
        SwitchHandleRef,
    >> = std::cell::RefCell::new(std::collections::HashMap::new());
}

#[doc(hidden)]
pub fn register_live_image(
    tree_id: TreeId,
    handle: std::rc::Rc<std::cell::RefCell<crate::image::ImageHandle>>,
    scope: &Scope,
) {
    let id = handle.borrow().id();
    LIVE_IMAGES.with(|images| {
        images.borrow_mut().insert((tree_id, id), handle);
    });
    scope.on_release(move || {
        LIVE_IMAGES.with(|images| {
            images.borrow_mut().remove(&(tree_id, id));
        });
    });
}

#[cfg(debug_assertions)]
fn unregister_live_subtree(tree: &WidgetTree, root: WidgetId) {
    let tree_id = tree.id();
    let mut widgets = vec![root];
    let mut stack = tree.children(root).to_vec();
    while let Some(id) = stack.pop() {
        widgets.push(id);
        stack.extend_from_slice(tree.children(id));
    }
    for id in widgets {
        unregister_live_editor(tree_id, id);
        LIVE_CHECKBOXES.with(|handles| {
            handles.borrow_mut().remove(&(tree_id, id));
        });
        LIVE_SWITCHES.with(|handles| {
            handles.borrow_mut().remove(&(tree_id, id));
        });
        LIVE_IMAGES.with(|handles| {
            handles.borrow_mut().remove(&(tree_id, id));
        });
        VIEW_BASE_STYLES.with(|bases| {
            bases.borrow_mut().remove(&(tree_id, id));
        });
        #[cfg(debug_assertions)]
        forget_live_scroll(tree_id, id);
    }
}

/// Convierte una ruta literal de proyecto a una clave lógica de asset.
///
/// Solo conserva rutas dentro de `assets/`; el filesystem del proyecto nunca
/// se consulta desde el runtime.
#[doc(hidden)]
pub fn asset_key_from_project_path(path: &str) -> Option<String> {
    #[cfg(debug_assertions)]
    {
        normalize_asset_key(std::path::Path::new(path))
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = path;
        None
    }
}

/// Resuelve una ruta `include_bytes!` respecto del archivo que invocó `view!`.
#[doc(hidden)]
pub fn asset_key_from_include(
    manifest_dir: &str,
    source_file: &str,
    include_path: &str,
) -> Option<String> {
    #[cfg(debug_assertions)]
    {
        let manifest_dir = std::path::Path::new(manifest_dir);
        let source_file = std::path::Path::new(source_file);
        let source_file = if source_file.is_absolute() {
            source_file.strip_prefix(manifest_dir).ok()?
        } else {
            source_file
        };
        // `file!()` puede venir relativo a la raíz del workspace
        // (`ui/tests/...`) aunque `CARGO_MANIFEST_DIR` ya apunta al crate
        // (`.../ui`). En ese caso quitamos el prefijo del directorio del
        // manifest antes de resolver el literal.
        let source_file = match (source_file.components().next(), manifest_dir.file_name()) {
            (Some(std::path::Component::Normal(first)), Some(crate_dir)) if first == crate_dir => {
                source_file.strip_prefix(crate_dir).ok()?
            }
            _ => source_file,
        };
        let include_path = std::path::Path::new(include_path);
        if include_path.is_absolute() {
            return None;
        }
        let candidate = source_file
            .parent()
            .unwrap_or_else(|| std::path::Path::new(""))
            .join(include_path);
        normalize_asset_key(&candidate)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (manifest_dir, source_file, include_path);
        None
    }
}

#[cfg(debug_assertions)]
fn normalize_asset_key(path: &std::path::Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => {
                parts.push(part.to_str()?.to_owned());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    let normalized = parts.join("/");
    ui_view::hot_asset::validate_path(&normalized).ok()
}

/// Versión vigente de un asset que `nui dev` reemplazó en este proceso.
#[cfg(debug_assertions)]
#[derive(Clone)]
struct HotAsset {
    sha256: String,
    bytes: Arc<[u8]>,
}

/// Bytes con los que debe montarse la imagen de `path`, si cambiaron desde que
/// se compiló la app.
#[cfg(debug_assertions)]
pub(crate) fn current_asset(path: &str) -> Option<Arc<[u8]>> {
    ACTIVE_TRANSPORT.with(|cell| {
        let transport = cell.borrow();
        let assets = transport.as_ref()?.assets.lock();
        let assets = assets.unwrap_or_else(|poison| poison.into_inner());
        assets.get(path).map(|asset| Arc::clone(&asset.bytes))
    })
}

/// Comprueba un asset recibido y lo decodifica, fuera del hilo de UI. `None` si
/// es la versión que ya está vigente.
#[cfg(debug_assertions)]
fn decode_hot_asset(
    current: Option<&HotAsset>,
    path: &str,
    sha256: &str,
    bytes: &[u8],
) -> Result<Option<engine::ImageData>, String> {
    ui_view::hot_asset::verify_payload(path, sha256, bytes)?;
    if current.is_some_and(|asset| asset.sha256 == sha256) {
        return Ok(None);
    }
    engine::decode_image(bytes)
        .map(Some)
        .map_err(|error| format!("imagen inválida: {error}"))
}

#[cfg(debug_assertions)]
fn apply_hot_asset(
    tree: &mut WidgetTree,
    path: &str,
    sha256: &str,
    bytes: impl Into<Arc<[u8]>>,
) -> Result<usize, String> {
    let bytes = bytes.into();
    ui_view::hot_asset::verify_payload(path, sha256, &bytes)?;
    let handles = LIVE_IMAGES.with(|images| {
        images
            .borrow()
            .iter()
            .filter(|((tree_id, _), _)| *tree_id == tree.id())
            .filter(|&(_, handle)| handle.borrow().matches_hot_asset(path))
            .map(|(_, handle)| handle.clone())
            .collect::<Vec<_>>()
    });
    let count = handles.len();
    for handle in handles {
        handle
            .borrow_mut()
            .replace_hot_asset(tree, std::sync::Arc::clone(&bytes));
    }
    Ok(count)
}

/// Registra el handle para que los estilos comunes puedan actualizarlo sin
/// perder el estado reactivo de la marca.
#[doc(hidden)]
pub fn register_live_checkbox(
    tree_id: TreeId,
    handle: std::rc::Rc<std::cell::RefCell<crate::controls::checkbox::CheckboxHandle>>,
    scope: &Scope,
) {
    let id = handle.borrow().id();
    LIVE_CHECKBOXES.with(|handles| {
        handles.borrow_mut().insert((tree_id, id), handle);
    });
    scope.on_release(move || {
        LIVE_CHECKBOXES.with(|handles| {
            handles.borrow_mut().remove(&(tree_id, id));
        });
    });
}

/// Registra un Switch para actualizar sus props sin reconstruir la vista.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn register_live_switch(
    tree_id: TreeId,
    handle: std::rc::Rc<std::cell::RefCell<crate::controls::switch::SwitchHandle>>,
    scope: &Scope,
) {
    let id = handle.borrow().id();
    LIVE_SWITCHES.with(|switches| {
        switches.borrow_mut().insert((tree_id, id), handle);
    });
    scope.on_release(move || {
        LIVE_SWITCHES.with(|switches| {
            switches.borrow_mut().remove(&(tree_id, id));
        });
    });
}

/// Captura el estilo base y aplica los estilos iniciales del nodo.
#[doc(hidden)]
pub fn mount_common_style(
    tree: &mut WidgetTree,
    id: WidgetId,
    kind: Kind,
    props: &[(PropName, Value)],
    scope: &Scope,
) {
    if !tree.contains(id) {
        return;
    }
    let tree_id = tree.id();
    let mut nodes = vec![id];
    let mut stack = if matches!(
        kind,
        Kind::Button | Kind::TextField | Kind::TextArea | Kind::Checkbox | Kind::Switch
    ) {
        tree.children(id).to_vec()
    } else {
        Vec::new()
    };
    while let Some(child) = stack.pop() {
        nodes.push(child);
        stack.extend_from_slice(tree.children(child));
    }
    let snapshots = nodes
        .into_iter()
        .filter(|widget| tree.contains(*widget))
        .map(|widget| {
            (
                (tree_id, widget),
                BaseStyle {
                    style: tree.style(widget).clone(),
                    paint: tree.paint(widget).clone(),
                    radius: tree.corner_radius(widget),
                    border: tree.border(widget),
                    opacity: tree.opacity(widget),
                },
            )
        })
        .collect::<Vec<_>>();
    let registered_widgets = snapshots
        .iter()
        .map(|((_, widget), _)| *widget)
        .collect::<Vec<_>>();
    VIEW_BASE_STYLES.with(|bases| {
        bases.borrow_mut().extend(snapshots);
    });
    apply_common_style(tree, id, kind, props);
    scope.on_release(move || {
        VIEW_BASE_STYLES.with(|bases| {
            let mut bases = bases.borrow_mut();
            for widget in registered_widgets {
                bases.remove(&(tree_id, widget));
            }
        });
    });
}

/// Aplica un conjunto completo de estilos, restaurando las props ausentes
/// desde el snapshot del montaje. No remonta ni sustituye el nodo.
#[doc(hidden)]
pub fn apply_common_style(
    tree: &mut WidgetTree,
    id: WidgetId,
    kind: Kind,
    props: &[(PropName, Value)],
) {
    if !tree.contains(id) {
        return;
    }
    let base = VIEW_BASE_STYLES.with(|bases| bases.borrow().get(&(tree.id(), id)).cloned());
    let Some(base) = base else { return };
    let get = |wanted| {
        if kind == Kind::Button
            && matches!(
                wanted,
                PropName::Background | PropName::Color | PropName::Radius | PropName::FontSize
            )
        {
            None
        } else {
            props
                .iter()
                .find(|(prop, _)| *prop == wanted)
                .map(|(_, value)| value)
        }
    };
    let num = |wanted| get(wanted).and_then(value_number);
    let color = |wanted| get(wanted).and_then(value_color);

    let is_editor = matches!(kind, Kind::TextField | Kind::TextArea);
    let mut style = tree.style(id).clone();
    style.padding = if is_editor {
        // En los editores `padding` es interior tipográfico: el motor lo usa
        // también para wrapping, caret, selección y scroll. Aplicarlo además
        // al border box duplicaría el espacio y desalinearía esas métricas.
        base.style.padding
    } else {
        num(PropName::Padding).map_or(base.style.padding, uniform_rect)
    };
    if matches!(kind, Kind::Column | Kind::Row | Kind::Scroll) {
        style.gap = num(PropName::Gap).map_or(base.style.gap, uniform_size);
    }
    style.margin = num(PropName::Margin).map_or(base.style.margin, uniform_rect_auto);
    style.size.width =
        get(PropName::Width).map_or(base.style.size.width, |v| dimension(&Some(v.clone())));
    style.size.height =
        get(PropName::Height).map_or(base.style.size.height, |v| dimension(&Some(v.clone())));
    style.flex_grow = num(PropName::Grow).unwrap_or(base.style.flex_grow);
    style.flex_shrink = num(PropName::Shrink).unwrap_or(base.style.flex_shrink);
    style.min_size.width = get(PropName::MinWidth).map_or(base.style.min_size.width, min_dimension);
    style.max_size.width = get(PropName::MaxWidth).map_or(base.style.max_size.width, min_dimension);
    style.min_size.height =
        get(PropName::MinHeight).map_or(base.style.min_size.height, min_dimension);
    if kind == Kind::Scroll
        && num(PropName::Grow).is_some_and(|grow| grow > 0.0)
        && get(PropName::MinHeight).is_none()
    {
        style.min_size.height = LengthPercentageAuto::length(0.0);
    }
    style.max_size.height =
        get(PropName::MaxHeight).map_or(base.style.max_size.height, min_dimension);
    style.align_self = if let Some(value) = get(PropName::AlignSelf).and_then(value_string) {
        match value {
            "start" => Some(engine::taffy::AlignSelf::FLEX_START),
            "center" => Some(engine::taffy::AlignSelf::CENTER),
            "end" => Some(engine::taffy::AlignSelf::FLEX_END),
            "stretch" => Some(engine::taffy::AlignSelf::STRETCH),
            _ => None,
        }
    } else {
        base.style.align_self
    };
    if matches!(kind, Kind::Column | Kind::Row | Kind::Scroll) {
        style.flex_wrap =
            get(PropName::Wrap)
                .and_then(value_string)
                .map_or(base.style.flex_wrap, |value| {
                    if value == "wrap" {
                        engine::taffy::FlexWrap::Wrap
                    } else {
                        engine::taffy::FlexWrap::NoWrap
                    }
                });
    }
    style.border = base.style.border;
    tree.set_style(id, style);

    if kind != Kind::Button {
        tree.set_corner_radius(id, num(PropName::Radius).or(base.radius).unwrap_or(0.0));
    }
    if get(PropName::Border).is_some() || get(PropName::BorderColor).is_some() {
        let width = num(PropName::Border)
            .or_else(|| base.border.map(|border| border.width))
            .unwrap_or(0.0);
        let color = color(PropName::BorderColor)
            .or_else(|| base.border.map(|border| border.color))
            .unwrap_or([0.0; 4]);
        tree.set_border(id, Border { width, color });
    } else if let Some(border) = base.border {
        tree.set_border(id, border);
    } else {
        tree.clear_border(id);
    }
    tree.set_opacity(id, num(PropName::Opacity).or(base.opacity).unwrap_or(1.0));

    if matches!(kind, Kind::TextField | Kind::TextArea) {
        LIVE_EDITORS.with(|editors| {
            if let Some(editor) = editors.borrow().get(&(tree.id(), id)).cloned() {
                let placeholder_color = color(PropName::PlaceholderColor)
                    .unwrap_or_else(|| crate::__view::srgb_rgba_from_hex(0x9A_A0_B5, 1.0));
                let text_color = color(PropName::Color);
                let font_size = num(PropName::FontSize);
                let weight = get(PropName::Weight)
                    .and_then(value_string)
                    .filter(|value| *value == "bold")
                    .map(|_| 700.0);
                let options = engine::text::TextLayoutOptions {
                    line_height: num(PropName::LineHeight),
                    align: match get(PropName::TextAlign).and_then(value_string) {
                        Some("center") => engine::text::TextAlign::Center,
                        Some("end") => engine::text::TextAlign::End,
                        _ => engine::text::TextAlign::Start,
                    },
                    wrap: kind == Kind::TextArea,
                    max_lines: None,
                };
                let background = color(PropName::Background);
                match editor {
                    EditorHandle::TextField(handle) => {
                        let handle = handle.borrow();
                        handle.set_placeholder_color(tree, placeholder_color);
                        handle.set_text_style(tree, weight, options);
                        if let Some(font_size) = font_size {
                            handle.set_font_size(tree, font_size);
                        } else {
                            handle.reset_font_size(tree);
                        }
                        if let Some(text_color) = text_color {
                            handle.set_text_color(tree, text_color);
                        } else {
                            handle.reset_text_color(tree);
                        }
                        if let Some(background) = background {
                            handle.set_background(tree, background);
                        } else {
                            handle.reset_background(tree);
                        }
                        match get(PropName::ImeAction).and_then(value_string) {
                            Some("enter") => handle.set_ime_action_with_tree(
                                tree,
                                engine::text_input::TextInputAction::None,
                            ),
                            Some("done") => handle.set_ime_action_with_tree(
                                tree,
                                engine::text_input::TextInputAction::Done,
                            ),
                            Some("next") => handle.set_ime_action_with_tree(
                                tree,
                                engine::text_input::TextInputAction::Next,
                            ),
                            _ => handle.reset_ime_action_with_tree(tree),
                        }
                        if let Some(padding) = num(PropName::Padding) {
                            handle.set_padding(tree, padding);
                        } else {
                            handle.reset_padding(tree);
                        }
                    }
                    EditorHandle::TextArea(handle) => {
                        let handle = handle.borrow();
                        handle.set_placeholder_color(tree, placeholder_color);
                        handle.set_text_style(tree, weight, options);
                        if let Some(font_size) = font_size {
                            handle.set_font_size(tree, font_size);
                        } else {
                            handle.reset_font_size(tree);
                        }
                        if let Some(text_color) = text_color {
                            handle.set_text_color(tree, text_color);
                        } else {
                            handle.reset_text_color(tree);
                        }
                        if let Some(background) = background {
                            handle.set_background(tree, background);
                        } else {
                            handle.reset_background(tree);
                        }
                        if let Some(padding) = num(PropName::Padding) {
                            handle.set_padding(tree, padding, padding);
                        } else {
                            handle.reset_padding(tree);
                        }
                    }
                }
            }
        });
    }

    if kind == Kind::Text {
        tree.set_text_layout_options(
            id,
            engine::text::TextLayoutOptions {
                line_height: num(PropName::LineHeight),
                align: match get(PropName::TextAlign).and_then(value_string) {
                    Some("center") => engine::text::TextAlign::Center,
                    Some("end") => engine::text::TextAlign::End,
                    _ => engine::text::TextAlign::Start,
                },
                wrap: true,
                max_lines: get(PropName::MaxLines)
                    .and_then(value_number)
                    .filter(|value| value.is_finite() && *value >= 1.0 && value.fract() == 0.0)
                    .map(|value| value as usize),
            },
        );
    }

    if kind != Kind::Button && !matches!(kind, Kind::TextField | Kind::TextArea) {
        let mut paint = tree.paint(id).clone();
        match (&mut paint, &base.paint) {
            (Paint::Solid { color: current }, Paint::Solid { color: base_color }) => {
                *current = color(PropName::Background).unwrap_or(*base_color);
            }
            (
                Paint::Text {
                    color: text_color,
                    font_size,
                    weight,
                    ..
                },
                Paint::Text {
                    color: base_color,
                    font_size: base_font_size,
                    weight: base_weight,
                    ..
                },
            ) => {
                *text_color = color(PropName::Color).unwrap_or(*base_color);
                *font_size = num(PropName::FontSize).unwrap_or(*base_font_size);
                *weight = get(PropName::Weight)
                    .and_then(value_string)
                    .map_or(*base_weight, |value| (value == "bold").then_some(700.0));
            }
            (Paint::None, _) => {
                if let Some(value) = color(PropName::Background) {
                    paint = Paint::Solid { color: value };
                } else {
                    paint = base.paint.clone();
                }
            }
            _ => {}
        }
        tree.set_paint(id, paint);
        let mut stack = if matches!(kind, Kind::Column | Kind::Row | Kind::Scroll) {
            Vec::new()
        } else {
            tree.children(id).to_vec()
        };
        while let Some(child) = stack.pop() {
            stack.extend_from_slice(tree.children(child));
            let child_base =
                VIEW_BASE_STYLES.with(|bases| bases.borrow().get(&(tree.id(), child)).cloned());
            let Some(child_base) = child_base else {
                continue;
            };
            let mut child_paint = tree.paint(child).clone();
            if let (
                Paint::Text {
                    color: text_color,
                    font_size,
                    weight,
                    ..
                },
                Paint::Text {
                    color: base_color,
                    font_size: base_font_size,
                    weight: base_weight,
                    ..
                },
            ) = (&mut child_paint, &child_base.paint)
            {
                let text_style_applies = !matches!(kind, Kind::Column | Kind::Row | Kind::Scroll);
                if text_style_applies {
                    *text_color = color(PropName::Color).unwrap_or(*base_color);
                    *font_size = num(PropName::FontSize).unwrap_or(*base_font_size);
                    *weight = get(PropName::Weight)
                        .and_then(value_string)
                        .map_or(*base_weight, |value| (value == "bold").then_some(700.0));
                }
                tree.set_paint(child, child_paint);
            }
        }
    }
    if kind == Kind::Checkbox {
        let color = color(PropName::CheckColor);
        LIVE_CHECKBOXES.with(|handles| {
            if let Some(handle) = handles.borrow().get(&(tree.id(), id)).cloned() {
                handle.borrow_mut().set_check_color(tree, color);
            }
        });
    }
    if kind == Kind::Image {
        LIVE_IMAGES.with(|images| {
            if let Some(image) = images.borrow().get(&(tree.id(), id)).cloned() {
                image.borrow().apply_ready_layout(tree);
            }
        });
    }
}

fn value_number(value: &Value) -> Option<f32> {
    match value {
        Value::Num(value) => Some(*value as f32),
        _ => None,
    }
}

fn min_dimension(value: &Value) -> LengthPercentageAuto {
    match value {
        Value::Num(value) => LengthPercentageAuto::length(*value as f32),
        Value::Str(value) if value == "100%" => LengthPercentageAuto::percent(1.0),
        _ => LengthPercentageAuto::auto(),
    }
}

fn value_color(value: &Value) -> Option<[f32; 4]> {
    match value {
        Value::Color(rgb, alpha) => Some(crate::__view::srgb_rgba_from_hex(*rgb, *alpha)),
        _ => None,
    }
}

fn value_string(value: &Value) -> Option<&str> {
    match value {
        Value::Str(value) => Some(value),
        _ => None,
    }
}

/// Convierte el RGBA devuelto por una expresión de estilo a la forma estable
/// de la IR (`#RRGGBBAA`) para el registro de `view!`.
#[doc(hidden)]
pub fn rgba_value(rgba: [f32; 4]) -> Value {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    let rgb = (channel(rgba[0]) << 16) | (channel(rgba[1]) << 8) | channel(rgba[2]);
    Value::Color(rgb, channel(rgba[3]) as f32 / 255.0)
}

fn view_theme_color_value(color: crate::theme::Color) -> Value {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    let rgb = (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b);
    Value::Color(rgb, color.a.clamp(0.0, 1.0))
}

/// Resuelve un token `view!` con el tema actual o con `Theme::light`.
///
/// La función se usa tanto por el código expandido al montar como por el hot
/// reload. El `ContextStore` no emite notificaciones al reemplazar valores;
/// una actualización hot posterior vuelve a resolver el tema vigente.
#[doc(hidden)]
pub fn resolve_view_token(store: Option<&ContextStore>, name: &str) -> Option<Value> {
    let theme = store
        .and_then(|store| store.resolve::<crate::theme::Theme>().ok())
        .unwrap_or_else(crate::theme::Theme::light);
    match theme.view_token(name)? {
        crate::theme::ViewTokenValue::Color(color) => Some(view_theme_color_value(color)),
        crate::theme::ViewTokenValue::Number(number) => Some(Value::Num(f64::from(number))),
    }
}

/// Resuelve un token cromático para las expansiones de builders especiales.
#[doc(hidden)]
pub fn resolve_view_color(store: Option<&ContextStore>, name: &str) -> Option<[f32; 4]> {
    match resolve_view_token(store, name)? {
        Value::Color(rgb, alpha) => Some(crate::__view::srgb_rgba_from_hex(rgb, alpha)),
        _ => None,
    }
}

/// Resuelve un token métrico para las expansiones de builders especiales.
#[doc(hidden)]
pub fn resolve_view_number(store: Option<&ContextStore>, name: &str) -> Option<f32> {
    match resolve_view_token(store, name)? {
        Value::Num(number) => Some(number as f32),
        _ => None,
    }
}

/// Sustituye las referencias a tokens de una lista de props por sus valores
/// del tema vigente, antes de aplicar el estilo al árbol.
#[doc(hidden)]
pub fn resolve_view_tokens(
    props: &mut [(PropName, Value)],
    store: Option<&ContextStore>,
) -> Result<(), String> {
    for (_, value) in props {
        if let Value::Token(name) = value {
            *value = resolve_view_token(store, name)
                .ok_or_else(|| format!("no se pudo resolver el token de tema `{name}`"))?;
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn resolve_view_node_tokens(
    node: &mut ViewNode,
    store: Option<&ContextStore>,
) -> Result<(), String> {
    resolve_view_tokens(&mut node.props, store)?;
    for child in &mut node.children {
        match child {
            ViewChild::Node(child) => resolve_view_node_tokens(child, store)?,
            ViewChild::If(flow) => {
                resolve_view_node_tokens(&mut flow.then_node, store)?;
                if let Some(other) = &mut flow.else_node {
                    resolve_view_node_tokens(other, store)?;
                }
            }
            ViewChild::For(flow) => resolve_view_node_tokens(&mut flow.body, store)?,
            ViewChild::Component { props, name, .. } => {
                if props
                    .iter()
                    .any(|(_, value)| matches!(value, Value::Token(_)))
                {
                    return Err(format!(
                        "el componente {name} no declara tipos de prop para resolver tokens de tema"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Registro de los nodos montados por una plantilla de flujo.
///
/// Cada `owner_id` representa una rama o fila concreta. Las keys son locales a
/// esa plantilla: una fila no comparte el registro de nodos de otra fila, aun
/// cuando ambas usen la misma key declarativa.
#[cfg(debug_assertions)]
#[derive(Clone, Default)]
pub struct FlowNodeRegistry {
    instances: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<u64, FlowNodeSnapshot>>>,
}

#[cfg(debug_assertions)]
#[derive(Clone, Default)]
struct FlowNodeSnapshot {
    view_id: &'static str,
    instance_id: u64,
    keys: std::collections::HashMap<String, WidgetId>,
    buttons: ButtonMap,
    editors: std::collections::HashMap<String, EditorHandle>,
    checkboxes: CheckboxMap,
    sliders: SliderMap,
    binds: std::collections::HashMap<String, BindSpec>,
    editor_refs: std::collections::HashMap<String, crate::focus::EditorRef>,
    expression_paths: std::collections::HashSet<String>,
    item_expression_accessors: Vec<ItemExpressionAccessor>,
    item_image_source_accessors: Vec<ItemImageSourceAccessor>,
    image_sources: std::collections::HashMap<String, crate::ImageSource>,
    actions: std::collections::HashMap<String, ActionFn>,
    flows: std::collections::HashMap<String, FlowMount>,
    component_mounts: std::collections::HashMap<String, ComponentMount>,
    scope: Scope,
    row_parent: Option<WidgetId>,
    store: Option<ContextStore>,
    template_source: Option<ViewNode>,
    resolved_template: Option<ViewNode>,
    components: Vec<ComponentInstance>,
    nested_flows: Vec<NestedFlowInstance>,
}

#[cfg(debug_assertions)]
impl FlowNodeRegistry {
    fn register(&self, owner_id: u64, snapshot: FlowNodeSnapshot) {
        self.instances.borrow_mut().insert(owner_id, snapshot);
    }

    fn unregister(&self, owner_id: u64) {
        self.instances.borrow_mut().remove(&owner_id);
    }

    fn snapshots(&self) -> Vec<FlowNodeSnapshot> {
        self.instances.borrow().values().cloned().collect()
    }

    fn snapshot_entries(&self) -> Vec<(u64, FlowNodeSnapshot)> {
        self.instances
            .borrow()
            .iter()
            .map(|(owner, snapshot)| (*owner, snapshot.clone()))
            .collect()
    }

    fn update(&self, owner_id: u64, snapshot: FlowNodeSnapshot) {
        if let Some(current) = self.instances.borrow_mut().get_mut(&owner_id) {
            *current = snapshot;
        }
    }
}

/// Mount de un binding `bind(<ruta>)` sobre un nodo ya montado.
pub type BindMount = std::rc::Rc<dyn Fn(&mut WidgetTree, WidgetId)>;
/// Escritura desde un editor hot-added a la señal de texto enlazada.
pub type EditorChange = std::rc::Rc<dyn Fn(String)>;

/// Callback sin argumentos que se conserva para click, submit y cambio.
pub type NoArgAction = std::rc::Rc<dyn Fn()>;
/// Interceptor de Enter con snapshot de edición y resultado de consumo.
pub type EnterAction = std::rc::Rc<dyn Fn(&engine::text_edit::TextEditSnapshot) -> bool>;
/// Acción de Backspace al inicio con snapshot de edición.
pub type BackspaceAction = std::rc::Rc<dyn Fn(&engine::text_edit::TextEditSnapshot)>;
/// Acción de navegación Back; `true` consume el evento y `false` lo delega.
pub type BackAction = std::rc::Rc<dyn Fn() -> bool>;

/// Variantes tipadas de una ruta `action(...)` compilada en la vista.
///
/// La misma ruta puede registrarse con más de una firma si se usa en props
/// distintas; la expansión genera únicamente los callbacks que aparecen en
/// el `view!`.
#[derive(Clone, Default)]
pub struct ActionFn {
    invoke: Option<NoArgAction>,
    on_enter: Option<EnterAction>,
    on_backspace_at_start: Option<BackspaceAction>,
    on_back: Option<BackAction>,
}

impl ActionFn {
    /// Construye las variantes que la macro registró para una ruta.
    #[must_use]
    pub fn new(
        invoke: Option<NoArgAction>,
        on_enter: Option<EnterAction>,
        on_backspace_at_start: Option<BackspaceAction>,
    ) -> Self {
        Self {
            invoke,
            on_enter,
            on_backspace_at_start,
            on_back: None,
        }
    }

    /// Construye las variantes que la macro registró, incluida navegación Back.
    #[must_use]
    pub fn with_back(
        invoke: Option<NoArgAction>,
        on_enter: Option<EnterAction>,
        on_backspace_at_start: Option<BackspaceAction>,
        on_back: Option<BackAction>,
    ) -> Self {
        Self {
            invoke,
            on_enter,
            on_backspace_at_start,
            on_back,
        }
    }

    /// Invoca el callback sin payload si la ruta se registró para esa clase.
    pub fn invoke(&self) {
        if let Some(action) = &self.invoke {
            action();
        }
    }

    /// Invoca el interceptor de Enter; `None` indica ruta no registrada para
    /// este evento.
    pub fn enter(&self, snapshot: &engine::text_edit::TextEditSnapshot) -> Option<bool> {
        self.on_enter.as_ref().map(|action| action(snapshot))
    }

    /// Invoca el callback de Backspace al inicio; `false` indica ruta no
    /// registrada para este evento.
    pub fn backspace_at_start(&self, snapshot: &engine::text_edit::TextEditSnapshot) -> bool {
        if let Some(action) = &self.on_backspace_at_start {
            action(snapshot);
            true
        } else {
            false
        }
    }

    /// Clona la acción Back registrada, si la ruta admite ese evento.
    #[must_use]
    pub fn back_action(&self) -> Option<BackAction> {
        self.on_back.clone()
    }

    /// Indica si esta ruta fue compilada para la prop solicitada.
    #[must_use]
    pub fn supports(&self, prop: PropName) -> bool {
        match prop {
            PropName::OnEnter => self.on_enter.is_some(),
            PropName::OnBackspaceAtStart => self.on_backspace_at_start.is_some(),
            PropName::OnBack => self.on_back.is_some(),
            _ => self.invoke.is_some(),
        }
    }
}
/// Lee de forma type-erased un valor escalar enlazado.
pub type ExpressionValueReader =
    std::sync::Arc<dyn Fn() -> Option<crate::hot_expr::Value> + Send + Sync>;
/// Lector type-erased de una ruta sobre el item de una fila.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub struct ItemExpressionAccessor {
    name: &'static str,
    read: std::sync::Arc<ItemExpressionValueReader>,
}

#[cfg(debug_assertions)]
type ItemExpressionValueReader = dyn Fn(&dyn Any) -> Option<crate::hot_expr::Value> + Send + Sync;

/// Lector tipado del `src` de una imagen dentro de una fila `for`.
///
/// A diferencia de `HotValue`, la fuente de imagen puede ser un `PathBuf`,
/// bytes o un `ImageSource`; la macro compilada conserva el tipo Rust real y
/// lo convierte con `Into<ImageSource>`.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub struct ItemImageSourceAccessor {
    key: &'static str,
    source: crate::ImageSource,
    read: std::sync::Arc<ItemImageSourceReader>,
}

#[cfg(debug_assertions)]
type ItemImageSourceReader = dyn Fn(&dyn Any) -> Option<crate::ImageSource> + Send + Sync;

#[cfg(debug_assertions)]
impl ItemExpressionAccessor {
    fn read_spec(&self, item: &dyn Any) -> Option<BindSpec> {
        (self.read)(item).map(|value| expression_value_spec(self.name, value))
    }
}

#[cfg(debug_assertions)]
impl ItemImageSourceAccessor {
    fn read_source(&self, item: &dyn Any) -> Option<crate::ImageSource> {
        (self.read)(item)
    }
}

/// Construye un lector `&Item -> HotValue` sin requerir que `Item` nombre un
/// tipo en el macro expandido. El argumento testigo fija el tipo concreto a
/// partir del item de `for`; el closure queda type-erased para el runtime.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn item_expression_accessor<T>(
    _item: &T,
    name: &'static str,
    read: impl Fn(&T) -> Option<crate::hot_expr::Value> + Send + Sync + 'static,
) -> ItemExpressionAccessor
where
    T: Any + Send + Sync + 'static,
{
    ItemExpressionAccessor {
        name,
        read: std::sync::Arc::new(move |item| item.downcast_ref::<T>().and_then(&read)),
    }
}

/// Construye un lector de fuente de imagen a partir del item real de una fila.
///
/// La lectura inicial se conserva para montar la imagen; lecturas posteriores
/// permiten actualizar el mismo `ImageHandle` cuando cambia la fila keyed.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn item_image_source_accessor<T, S>(
    item: &T,
    key: &'static str,
    read: impl Fn(&T) -> S + Send + Sync + 'static,
) -> ItemImageSourceAccessor
where
    T: Any + Send + Sync + 'static,
    S: Into<crate::ImageSource> + 'static,
{
    let source = read(item).into();
    ItemImageSourceAccessor {
        key,
        source,
        read: std::sync::Arc::new(move |item| {
            item.downcast_ref::<T>().map(|item| read(item).into())
        }),
    }
}

/// Suscribe un recálculo a una señal ya enlazada.
pub type ExpressionSubscriber =
    std::sync::Arc<dyn Fn(Box<dyn FnMut() + Send>) -> engine::state::Subscription + Send + Sync>;
/// Montador generado para un flujo anidado dentro de una plantilla.
#[cfg(debug_assertions)]
pub type FlowMount = std::rc::Rc<
    std::cell::RefCell<
        Box<
            dyn for<'a, 'b> FnMut(
                &mut crate::UiContext<'a>,
                &'b ViewChild,
            ) -> (WidgetId, FlowHandle),
        >,
    >,
>;
/// Montador compilado para un componente dentro de una plantilla de flujo.
#[cfg(debug_assertions)]
pub type ComponentMount = std::rc::Rc<
    std::cell::RefCell<
        Box<dyn for<'a, 'b> FnMut(&mut crate::UiContext<'a>, &'b ViewChild) -> WidgetId>,
    >,
>;

/// Resolvers generados por la macro para una plantilla de flujo.
#[cfg(debug_assertions)]
pub struct FlowEnvRegistrations {
    /// Bindings disponibles en la fila o rama.
    pub binds: Vec<BindSpec>,
    /// Lecturas escalares de las expresiones compiladas en esta fila o rama.
    pub expression_values: Vec<BindSpec>,
    /// Lectores de campos del item que permiten refrescar las expresiones al
    /// actualizarse una fila retenida.
    pub item_expression_accessors: Vec<ItemExpressionAccessor>,
    /// Lectores tipados de `Image.src` vinculados al item de la fila.
    pub item_image_source_accessors: Vec<ItemImageSourceAccessor>,
    /// Referencias a editores visibles en esta rama o fila.
    pub editor_refs: Vec<(String, crate::focus::EditorRef)>,
    /// Acciones disponibles en la fila o rama.
    pub actions: Vec<(&'static str, ActionFn)>,
    /// Flujos hijos indexados por la ruta de hijos de la IR.
    pub flows: Vec<(&'static str, FlowMount)>,
    /// Componentes hijos indexados por la ruta de hijos de la IR.
    pub components: Vec<(String, ComponentMount)>,
}

/// Entorno de referencias capturadas para una instancia de plantilla dinámica.
#[cfg(debug_assertions)]
#[derive(Clone, Default)]
pub struct FlowEnv {
    /// Identidad de la invocación de `view!`.
    pub view_id: &'static str,
    /// Instancia concreta de la invocación de `view!`.
    pub instance_id: u64,
    /// Identidad de esta fila o rama dentro del registro de nodos.
    pub owner_id: u64,
    /// Registro aislado de nodos de la plantilla propietaria.
    pub nodes: FlowNodeRegistry,
    /// Resolvers de bindings disponibles en esta fila o rama.
    pub binds: std::collections::HashMap<String, BindSpec>,
    /// Lecturas de expresiones capturadas para refrescar cada fila retenida.
    pub expression_values: std::collections::HashMap<String, BindSpec>,
    /// Lectores tipados de rutas del item de la fila actual.
    pub item_expression_accessors: Vec<ItemExpressionAccessor>,
    /// Fuentes iniciales de imágenes compiladas para la fila actual.
    pub image_sources: std::collections::HashMap<String, crate::ImageSource>,
    /// Lectores tipados para actualizar imágenes de una fila retained.
    pub item_image_source_accessors: Vec<ItemImageSourceAccessor>,
    /// Referencias capturadas por ruta para editores declarados en la plantilla.
    pub editor_refs: std::collections::HashMap<String, crate::focus::EditorRef>,
    /// Acciones disponibles en esta fila o rama.
    pub actions: std::collections::HashMap<String, ActionFn>,
    /// Montadores de flujos hijos indexados por la ruta de hijos de la IR.
    pub flows: std::collections::HashMap<String, FlowMount>,
    /// Componentes compilados de la plantilla, indexados en orden de recorrido.
    pub components: std::collections::HashMap<String, ComponentMount>,
}

#[cfg(debug_assertions)]
impl FlowEnv {
    /// Construye el entorno a partir de resolvers generados por la macro.
    pub fn new(
        view_id: &'static str,
        instance_id: u64,
        owner_id: u64,
        nodes: FlowNodeRegistry,
        registrations: FlowEnvRegistrations,
    ) -> Self {
        let mut binds = registrations
            .binds
            .into_iter()
            .map(|bind| (bind.name.to_string(), bind))
            .collect::<std::collections::HashMap<_, _>>();
        let expression_values = registrations
            .expression_values
            .into_iter()
            .map(|bind| (bind.name.to_string(), bind))
            .filter(|(name, _)| !binds.contains_key(name))
            .collect::<std::collections::HashMap<_, _>>();
        let item_expression_accessors = registrations.item_expression_accessors;
        let item_image_source_accessors = registrations.item_image_source_accessors;
        let image_sources = item_image_source_accessors
            .iter()
            .map(|accessor| (accessor.key.to_owned(), accessor.source.clone()))
            .collect();
        let editor_refs = registrations.editor_refs.into_iter().collect();
        binds.extend(
            expression_values
                .iter()
                .map(|(name, bind)| (name.clone(), bind.clone())),
        );
        Self {
            view_id,
            instance_id,
            owner_id,
            nodes,
            binds,
            expression_values,
            item_expression_accessors,
            image_sources,
            item_image_source_accessors,
            editor_refs,
            actions: registrations
                .actions
                .into_iter()
                .map(|(name, action)| (name.to_string(), action))
                .collect(),
            flows: registrations
                .flows
                .into_iter()
                .map(|(path, mount)| (path.to_owned(), mount))
                .collect(),
            components: registrations.components.into_iter().collect(),
        }
    }
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn decode_flow_template(ir: &str) -> Result<ViewNode, HotError> {
    decode(ir).map_err(|error| HotError::NeedsRebuild(format!("IR de flujo inválida: {error}")))
}

/// Plantilla dinámica viva; en debug un apply estructural puede sustituirla y
/// pedir que el flujo reconstruya sus instancias.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub struct FlowHandle {
    /// IR de la(s) plantilla(s) actualizadas por hot reload.
    pub templates: Vec<std::rc::Rc<std::cell::RefCell<ViewNode>>>,
    /// Registros de nodos alineados con `templates`.
    pub template_nodes: Vec<FlowNodeRegistry>,
    /// Paths que la compilación inicial dejó disponibles.
    pub paths: std::collections::HashSet<&'static str>,
    /// Reconstruye las instancias actualmente montadas del flujo.
    pub remount: std::rc::Rc<dyn Fn(&mut WidgetTree)>,
    /// Sustituye la señal de una condición `if` sin dejar activa la anterior.
    pub update_condition: Option<FlowConditionUpdate>,
    /// Comprueba si otra señal registrada puede alimentar este `for`.
    pub can_update_each: Option<FlowEachSupports>,
    /// Sustituye la señal del iterable registrado y reconcilia solo este flujo.
    pub update_each: Option<FlowEachUpdate>,
}

#[cfg(debug_assertions)]
/// Actualiza la condición activa de un flujo y reemplaza sus suscripciones.
pub type FlowConditionUpdate =
    std::rc::Rc<dyn Fn(&mut WidgetTree, Signal<bool>, Vec<engine::state::Subscription>)>;

#[cfg(debug_assertions)]
/// Comprueba compatibilidad de tipo de una señal iterable.
pub type FlowEachSupports = std::rc::Rc<dyn Fn(&dyn Any) -> bool>;

#[cfg(debug_assertions)]
/// Cambia el origen de un iterable de `for` ya compilado.
pub type FlowEachUpdate = std::rc::Rc<dyn Fn(&mut WidgetTree, &dyn Any) -> bool>;

#[cfg(debug_assertions)]
#[derive(Clone)]
struct NestedFlowInstance {
    path: String,
    widget: WidgetId,
    handle: FlowHandle,
}
/// Constructor de checkbox vinculado a una señal bool registrada.
pub type CheckboxMount = std::rc::Rc<
    dyn Fn(
        &mut crate::UiContext<'_>,
        String,
        Option<Box<dyn FnMut(bool)>>,
    ) -> crate::controls::checkbox::CheckboxHandle,
>;
/// Constructor de switch vinculado a una señal bool registrada.
pub type SwitchMount = std::rc::Rc<
    dyn Fn(
        &mut crate::UiContext<'_>,
        String,
        Option<Box<dyn FnMut(bool)>>,
    ) -> crate::controls::switch::SwitchHandle,
>;
/// Constructor de slider cuya señal se resuelve desde el binding registrado.
pub type SliderMount = std::rc::Rc<
    dyn Fn(
        &mut crate::UiContext<'_>,
        crate::controls::slider::SliderProps,
    ) -> crate::controls::slider::SliderHandle,
>;

/// Estado recopilado por la expansión de `view!` al registrar una vista.
pub struct ViewRegistration {
    /// Identificador estable de la invocación.
    pub view_id: &'static str,
    /// Identidad única de este montaje (no de la invocación de macro).
    pub instance_id: u64,
    /// IR inicial serializada.
    pub ir_text: &'static str,
    /// Nodos montados, indexados por key.
    pub keys: Vec<(&'static str, WidgetId)>,
    /// Handles de botones montados, indexados por key.
    pub buttons: Vec<(
        &'static str,
        std::rc::Rc<std::cell::RefCell<crate::controls::button::ButtonHandle>>,
    )>,
    /// Handles de editores para aplicar props hot.
    pub editors: Vec<(&'static str, EditorHandle)>,
    /// Referencias capturadas que pueden usarse también en montajes hot.
    pub editor_refs: Vec<(String, crate::focus::EditorRef)>,
    /// Handles de checkbox retenidos por key.
    pub checkboxes: Vec<(
        &'static str,
        std::rc::Rc<std::cell::RefCell<crate::controls::checkbox::CheckboxHandle>>,
    )>,
    /// Handles de sliders montados, indexados por key.
    #[cfg(debug_assertions)]
    pub sliders: Vec<(
        &'static str,
        std::rc::Rc<std::cell::RefCell<crate::controls::slider::SliderHandle>>,
    )>,
    /// Instancias compiladas de componentes con scope independiente.
    #[cfg(debug_assertions)]
    pub components: Vec<ComponentInstance>,
    /// Bindings disponibles para la vista.
    pub binds: Vec<BindSpec>,
    /// Acciones disponibles para la vista.
    pub actions: Vec<(&'static str, ActionFn)>,
    /// Flujos compilados que pueden sustituir su plantilla en hot reload.
    #[cfg(debug_assertions)]
    pub flows: Vec<FlowHandle>,
    /// Scope dueño de los nodos.
    pub scope: Scope,
    /// Store de contexto capturado al montar.
    pub store: Option<ContextStore>,
}

/// Registro vivo de una llamada a `#[ui::component]` en una vista.
#[cfg(debug_assertions)]
#[derive(Clone)]
pub struct ComponentInstance {
    /// Identificador declarativo del componente.
    pub name: String,
    /// Key declarativa de la instancia.
    pub key: String,
    /// Props declarativas de la instancia.
    pub props: Vec<(String, Value)>,
    /// Scope independiente del componente.
    pub scope: Scope,
    /// Raíz visual montada.
    pub root: WidgetId,
    /// Padre visual de la raíz.
    pub parent: WidgetId,
    /// Posición de la raíz entre los hijos del padre.
    pub index: usize,
    /// Señales locales registradas en orden durante la construcción.
    pub local_signals: Vec<HotLocalSignal>,
}

#[cfg(debug_assertions)]
type ComponentDeclaration = (String, String, Vec<(String, Value)>);
#[cfg(debug_assertions)]
type ComponentPlacement = (String, String, String, Vec<(String, Value)>);

/// Handle retenido de un editor de texto.
#[derive(Clone)]
pub enum EditorHandle {
    /// Campo de una línea.
    TextField(std::rc::Rc<std::cell::RefCell<crate::controls::text_field::TextFieldHandle>>),
    /// Área multilínea.
    TextArea(std::rc::Rc<std::cell::RefCell<crate::controls::text_area::TextAreaHandle>>),
}

thread_local! {
    static LIVE_EDITORS: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), EditorHandle>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(debug_assertions)]
thread_local! {
    /// Identidad de los editores de `LIVE_EDITORS` declarados en `view!`.
    static EDITOR_NAMES: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), EditorName>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// Componentes montados, por su raíz visual. Una raíz puede pertenecer a
    /// varios: un componente puede devolver la raíz de otro.
    static LIVE_COMPONENTS: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), Vec<LiveComponent>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// Señal que muestra cada editor con `bind`.
    static EDITOR_MODELS: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), crate::restore::editor::Model>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static LIVE_SCROLLS: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), LiveScroll>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// Scope propio de cada control que un hot reload volvió a montar.
    static REMOUNTED: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), Scope>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// Raíz nueva de cada vista que cambió de raíz en caliente: `view!` monta la
    /// compilada y devuelve esta.
    static REPLACED_ROOTS: std::cell::RefCell<std::collections::HashMap<(TreeId, WidgetId), WidgetId>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// Reconstrucciones en curso; una puede provocar otra.
    static REBUILDS: std::cell::RefCell<Vec<Rebuild>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Quién es un editor: su instancia, su vista y su `key`.
#[cfg(debug_assertions)]
#[derive(Clone)]
struct EditorName {
    instance: Option<std::rc::Rc<crate::identity::Identity>>,
    view_id: std::rc::Rc<str>,
    key: std::rc::Rc<str>,
}

#[cfg(debug_assertions)]
impl EditorName {
    fn hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        crate::identity::hash(self.instance.as_ref()).hash(&mut hasher);
        (&self.view_id, &self.key).hash(&mut hasher);
        hasher.finish()
    }

    fn same(&self, other: &Self) -> bool {
        self.view_id == other.view_id
            && self.key == other.key
            && crate::identity::Identity::same(self.instance.as_ref(), other.instance.as_ref())
    }
}

/// Un `Scroll` de `view!`: su instancia y su `key`.
#[cfg(debug_assertions)]
#[derive(Clone)]
struct LiveScroll {
    instance: Option<std::rc::Rc<crate::identity::Identity>>,
    key: std::rc::Rc<str>,
    scroll: std::rc::Rc<crate::restore::scroll::LiveScroll>,
}

/// Registra un `Scroll` de `view!` mientras viva su scope.
#[cfg(debug_assertions)]
pub(crate) fn register_live_scroll(
    tree_id: TreeId,
    scope: &Scope,
    key: &str,
    widget: WidgetId,
    scroll: crate::restore::scroll::LiveScroll,
) {
    let live = LiveScroll {
        instance: scope.identity(),
        key: key.into(),
        scroll: std::rc::Rc::new(scroll),
    };
    LIVE_SCROLLS.with(|scrolls| scrolls.borrow_mut().insert((tree_id, widget), live));
    scope.on_release(move || forget_live_scroll(tree_id, widget));
}

#[cfg(debug_assertions)]
fn forget_live_scroll(tree_id: TreeId, widget: WidgetId) {
    let live = LIVE_SCROLLS.with(|scrolls| scrolls.borrow_mut().remove(&(tree_id, widget)));
    if let Some(live) = live {
        live.scroll.retire();
    }
}

#[cfg(debug_assertions)]
#[derive(Clone)]
struct LiveComponent {
    name: String,
    instance: Option<std::rc::Rc<crate::identity::Identity>>,
    signals: Vec<HotLocalSignal>,
}

/// Señales de los componentes interiores del que se está reconstruyendo. Cada
/// instancia nueva retira las de su misma identidad.
#[cfg(debug_assertions)]
#[derive(Default)]
struct Rebuild {
    pending: std::collections::HashMap<u64, Vec<LiveComponent>>,
    mismatch: Option<String>,
}

/// Nombra los editores de una vista montada para poder reconocerlos después de
/// una reconstrucción.
#[cfg(debug_assertions)]
fn name_editors(
    tree_id: TreeId,
    scope: &Scope,
    view_id: &str,
    editors: &std::collections::HashMap<String, EditorHandle>,
) {
    if editors.is_empty() {
        return;
    }
    let (instance, view_id) = (scope.identity(), std::rc::Rc::<str>::from(view_id));
    for (key, editor) in editors {
        let id = (tree_id, editor_widget_id(editor));
        // Solo los registrados: su baja también retira el nombre.
        if !LIVE_EDITORS.with(|live| live.borrow().contains_key(&id)) {
            continue;
        }
        let name = EditorName {
            instance: instance.clone(),
            view_id: view_id.clone(),
            key: key.as_str().into(),
        };
        EDITOR_NAMES.with(|names| names.borrow_mut().insert(id, name));
        // Desde ahora se distingue lo que escribe el usuario de lo que llega
        // del modelo.
        if let Some(access) = editor.access() {
            crate::restore::editor::Carried::track(&*access);
        }
    }
}

/// Recuerda las señales locales de un componente mientras viva su scope.
/// Raíz actual de una vista cuya raíz compilada es `root`.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn current_root(tree_id: TreeId, mut root: WidgetId) -> WidgetId {
    REPLACED_ROOTS.with(|roots| {
        let roots = roots.borrow();
        while let Some(new) = roots.get(&(tree_id, root)) {
            root = *new;
        }
        root
    })
}

/// La vista de `scope` cambió de raíz: si es la de un componente, quien lo
/// contiene lo conocía por la anterior.
#[cfg(debug_assertions)]
fn replace_root(tree_id: TreeId, scope: &Scope, old: WidgetId, new: WidgetId) {
    REPLACED_ROOTS.with(|roots| roots.borrow_mut().insert((tree_id, old), new));
    scope.on_release(move || {
        REPLACED_ROOTS.with(|roots| roots.borrow_mut().remove(&(tree_id, old)));
    });
    LIVE_COMPONENTS.with(|components| {
        let mut components = components.borrow_mut();
        if let Some(live) = components.remove(&(tree_id, old)) {
            components.entry((tree_id, new)).or_default().extend(live);
        }
    });
    VIEWS.with(|views| {
        (views.borrow_mut().values_mut().flatten())
            .filter(|view| view.tree_id == tree_id)
            .flat_map(|view| &mut view.components)
            .filter(|component| component.root == old)
            .for_each(|component| component.root = new);
    });
}

#[cfg(debug_assertions)]
fn track_component(component: &ComponentInstance) {
    let Some(tree_id) = component.scope.tree() else {
        return;
    };
    if component.local_signals.is_empty() {
        return;
    }
    let id = (tree_id, component.root);
    let instance = component.scope.identity();
    let live = LiveComponent {
        name: component.name.clone(),
        instance: instance.clone(),
        signals: component.local_signals.clone(),
    };
    LIVE_COMPONENTS.with(|components| components.borrow_mut().entry(id).or_default().push(live));
    component.scope.on_release(move || {
        let retired = LIVE_COMPONENTS.with(|components| {
            let mut components = components.borrow_mut();
            let position = |live: &[LiveComponent]| {
                live.iter()
                    .position(|live| match (&live.instance, &instance) {
                        (Some(left), Some(right)) => std::rc::Rc::ptr_eq(left, right),
                        (left, right) => left.is_none() && right.is_none(),
                    })
            };
            // Su raíz pudo cambiar en caliente.
            let id = (components.get(&id).and_then(|live| position(live)))
                .map(|_| id)
                .or_else(|| {
                    (components.iter())
                        .find(|(key, live)| key.0 == id.0 && position(live).is_some())
                        .map(|(key, _)| *key)
                })?;
            let live = components.get_mut(&id)?;
            let index = position(live)?;
            let retired = live.swap_remove(index);
            if live.is_empty() {
                components.remove(&id);
            }
            Some(retired)
        });
        // Sus señales pueden ejecutar `Drop` de la app.
        drop(retired);
    });
}

/// Señales que tenía esta misma instancia antes de reconstruir al componente
/// que la contiene.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn take_rebuilt_signals(scope: &Scope, name: &str) -> Option<Vec<HotLocalSignal>> {
    let instance = scope.identity();
    REBUILDS.with(|rebuilds| {
        let mut rebuilds = rebuilds.borrow_mut();
        let rebuild = rebuilds.last_mut()?;
        let candidates = rebuild
            .pending
            .get_mut(&crate::identity::hash(instance.as_ref()))?;
        let is_same = |live: &LiveComponent| {
            live.name == name
                && crate::identity::Identity::same(live.instance.as_ref(), instance.as_ref())
        };
        let index = candidates.iter().position(is_same)?;
        // Varias con la misma identidad: no hay forma de saber cuál es.
        if candidates.iter().filter(|live| is_same(live)).count() > 1 {
            return None;
        }
        Some(candidates.swap_remove(index).signals)
    })
}

/// Un componente interior reutilizó señales que ya no encajan.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn report_rebuild_mismatch(mismatch: Option<String>) {
    if mismatch.is_some() {
        REBUILDS.with(|rebuilds| {
            if let Some(rebuild) = rebuilds.borrow_mut().last_mut()
                && rebuild.mismatch.is_none()
            {
                rebuild.mismatch = mismatch;
            }
        });
    }
}

/// Baja de un editor en todos los registros.
fn forget_live_editor(tree_id: TreeId, widget: WidgetId) {
    let editor = LIVE_EDITORS.with(|editors| editors.borrow_mut().remove(&(tree_id, widget)));
    #[cfg(debug_assertions)]
    {
        EDITOR_NAMES.with(|names| names.borrow_mut().remove(&(tree_id, widget)));
        EDITOR_MODELS.with(|models| models.borrow_mut().remove(&(tree_id, widget)));
    }
    drop(editor);
}

/// Registra un editor en el hilo UI y lo retira cuando se desmonta su Scope.
pub fn register_live_editor(tree_id: TreeId, scope: &Scope, editor: EditorHandle) {
    let widget = match &editor {
        EditorHandle::TextField(handle) => handle.borrow().id(),
        EditorHandle::TextArea(handle) => handle.borrow().id(),
    };
    LIVE_EDITORS.with(|editors| {
        editors.borrow_mut().insert((tree_id, widget), editor);
    });
    scope.on_release(move || forget_live_editor(tree_id, widget));
}

impl EditorHandle {
    /// Protege el editor: ver `TextFieldHandle::mark_sensitive`.
    #[doc(hidden)]
    pub fn protect(&self, secure: bool) {
        match (self, secure) {
            (Self::TextField(handle), true) => handle.borrow().mark_secure(),
            (Self::TextField(handle), false) => handle.borrow().mark_sensitive(),
            (Self::TextArea(handle), true) => handle.borrow().mark_secure(),
            (Self::TextArea(handle), false) => handle.borrow().mark_sensitive(),
        }
    }

    /// `false`: la restauración no le devuelve el foco
    /// (`restore_focus: false`).
    #[doc(hidden)]
    pub fn set_restore_focus(&self, restore: bool) {
        match self {
            Self::TextField(handle) => handle.borrow().set_restore_focus(restore),
            Self::TextArea(handle) => handle.borrow().set_restore_focus(restore),
        }
    }

    /// Indica si el contenido del editor es sensible.
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        match self {
            Self::TextField(handle) => handle.borrow().is_sensitive(),
            Self::TextArea(handle) => handle.borrow().is_sensitive(),
        }
    }

    /// Ni el texto ni sus posiciones se pueden copiar a otro editor.
    #[cfg(debug_assertions)]
    fn holds_sensitive(&self) -> bool {
        match self {
            Self::TextField(handle) => handle.borrow().holds_sensitive(),
            Self::TextArea(handle) => handle.borrow().holds_sensitive(),
        }
    }

    #[cfg(debug_assertions)]
    fn access(&self) -> Option<std::rc::Rc<dyn crate::restore::EditorAccess>> {
        match self {
            Self::TextField(handle) => handle.borrow().restore_access(),
            Self::TextArea(handle) => handle.borrow().restore_access(),
        }
    }

    #[cfg(debug_assertions)]
    fn tree_id(&self) -> TreeId {
        use crate::TreeHandle;
        match self {
            Self::TextField(handle) => handle.borrow().tree_id(),
            Self::TextArea(handle) => handle.borrow().tree_id(),
        }
    }

    /// Un hot reload lo sustituyó por otro editor.
    #[cfg(debug_assertions)]
    fn retire(&self) {
        match self {
            Self::TextField(handle) => handle.borrow().retire(),
            Self::TextArea(handle) => handle.borrow().retire(),
        }
    }

    /// Señal que muestra, si tiene `bind`.
    #[cfg(debug_assertions)]
    fn model(&self) -> Option<crate::restore::editor::Model> {
        let id = (self.tree_id(), editor_widget_id(self));
        EDITOR_MODELS.with(|models| models.borrow().get(&id).cloned())
    }

    /// Enlaza la señal que recibe el texto del editor.
    #[doc(hidden)]
    pub fn link_signal(&self, signal: &Signal<String>) {
        #[cfg(debug_assertions)]
        {
            let id = (self.tree_id(), editor_widget_id(self));
            // Solo los registrados: su baja también retira esta entrada.
            if LIVE_EDITORS.with(|live| live.borrow().contains_key(&id)) {
                let model = (signal.downgrade(), signal.state_address());
                EDITOR_MODELS.with(|models| models.borrow_mut().insert(id, model));
            }
        }
        match self {
            Self::TextField(handle) => handle.borrow().link_signal(signal),
            Self::TextArea(handle) => handle.borrow().link_signal(signal),
        }
    }
}

/// Callback de bind_with para `TextField`.
pub fn apply_field(tree: &mut WidgetTree, widget: WidgetId, value: &String) {
    LIVE_EDITORS.with(
        |editors| match editors.borrow().get(&(tree.id(), widget)).cloned() {
            Some(EditorHandle::TextField(handle)) if handle.borrow().value(tree) != *value => {
                handle.borrow_mut().set_value(tree, value);
                // Lo escribió el modelo, no el usuario: base del borrador.
                handle.borrow().model_synced();
            }
            Some(EditorHandle::TextArea(handle)) if handle.borrow().value(tree) != *value => {
                handle.borrow().set_value(tree, value);
                handle.borrow().model_synced();
            }
            _ => {}
        },
    );
}

/// Callback de bind_with para `TextArea`.
pub fn apply_area(tree: &mut WidgetTree, widget: WidgetId, value: &String) {
    LIVE_EDITORS.with(|editors| {
        if let Some(EditorHandle::TextArea(handle)) =
            editors.borrow().get(&(tree.id(), widget)).cloned()
            && handle.borrow().value(tree) != *value
        {
            handle.borrow().set_value(tree, value);
            // Lo escribió el modelo, no el usuario: base del borrador.
            handle.borrow().model_synced();
        }
    });
}

/// Aplica un `SetValue` accesible a un editor registrado por `view!`.
///
/// Escribe a través del handle del control (no directamente al árbol), de modo
/// que se conserva la misma ruta `on_change_with_tree` y, si existe, el binding
/// hacia la `Signal` de la aplicación. Devuelve `false` si el widget no es un
/// editor declarativo vivo o no tiene semántica instalada.
pub fn dispatch_accessible_set_value(
    tree: &mut WidgetTree,
    semantics: &engine::semantics::SemanticStore,
    widget: WidgetId,
    value: &str,
) -> bool {
    if semantics.semantic(widget).is_none() || !tree.contains(widget) {
        return false;
    }
    let editor = LIVE_EDITORS.with(|editors| editors.borrow().get(&(tree.id(), widget)).cloned());
    match editor {
        Some(EditorHandle::TextField(handle)) => {
            handle.borrow_mut().set_value(tree, value);
            true
        }
        Some(EditorHandle::TextArea(handle)) => {
            handle.borrow().set_value(tree, value);
            true
        }
        None => false,
    }
}

/// Retira explícitamente el editor al quitar su nodo durante hot reload.
pub fn unregister_live_editor(tree_id: TreeId, widget: WidgetId) {
    forget_live_editor(tree_id, widget);
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn live_editor_count_for_test(tree_id: TreeId) -> usize {
    LIVE_EDITORS.with(|editors| {
        editors
            .borrow()
            .keys()
            .filter(|(registered_tree, _)| *registered_tree == tree_id)
            .count()
    })
}

/// Editor vivo de un widget concreto.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn live_editor_for_test(tree_id: TreeId, widget: WidgetId) -> Option<EditorHandle> {
    LIVE_EDITORS.with(|editors| editors.borrow().get(&(tree_id, widget)).cloned())
}

/// Editores con nombre y componentes con señales registrados en un árbol.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn live_instances_for_test(tree_id: TreeId) -> (usize, usize) {
    let editors = EDITOR_NAMES.with(|names| {
        let names = names.borrow();
        names.keys().filter(|(tree, _)| *tree == tree_id).count()
    });
    let components = LIVE_COMPONENTS.with(|components| {
        let components = components.borrow();
        let live = components.iter().filter(|((tree, _), _)| *tree == tree_id);
        live.map(|(_, live)| live.len()).sum()
    });
    (editors, components)
}

/// Binding registrado por la macro: nombre normalizado, montaje y valor inicial.
#[derive(Clone)]
pub struct BindSpec {
    /// Ruta normalizada (`modelo.mensaje`).
    pub name: &'static str,
    /// Monta el binding sobre un `WidgetId` del árbol.
    pub mount: BindMount,
    /// Binding de editores (usa el callback que actualiza su estado interno).
    pub mount_editor: Option<BindMount>,
    /// Callback de edición para nodos de editor agregados en caliente.
    pub editor_change: Option<EditorChange>,
    /// Montaje de checkbox controlado por esta señal booleana.
    pub mount_checkbox: Option<CheckboxMount>,
    /// Montaje de switch controlado por esta señal booleana.
    pub mount_switch: Option<SwitchMount>,
    /// Montaje de slider controlado por esta señal numérica.
    pub mount_slider: Option<SliderMount>,
    /// Valor textual inicial de la señal en el momento del registro.
    pub initial: String,
    /// Lectura escalar para evaluar expresiones declarativas soportadas.
    pub expression_value: ExpressionValueReader,
    /// Suscripción type-erased para invalidar expresiones derivadas.
    pub subscribe_expression: ExpressionSubscriber,
    /// Señal booleana, cuando el tipo del bind permite usarla como condición.
    pub condition_signal: Option<Signal<bool>>,
    /// Señal original type-erased para resolver cambios de fuente de `for`.
    pub signal: std::sync::Arc<dyn Any + Send + Sync>,
}

impl BindSpec {
    /// Texto vigente de la señal. La copia `initial` puede estar atrasada y,
    /// en una señal sensible, está vacía a propósito.
    #[cfg(debug_assertions)]
    fn current_text(&self) -> String {
        self.text_signal()
            .map_or_else(|| self.initial.clone(), Signal::get)
    }

    #[cfg(debug_assertions)]
    fn text_signal(&self) -> Option<&Signal<String>> {
        self.signal.downcast_ref::<Signal<String>>()
    }
}

/// Construye un [`BindSpec`] (helper que consume la expansión de `view!`).
#[allow(clippy::too_many_arguments)]
pub fn bind_spec<F>(
    name: &'static str,
    initial: String,
    mount: F,
    mount_editor: Option<BindMount>,
    editor_change: Option<EditorChange>,
    mount_checkbox: Option<CheckboxMount>,
    mount_switch: Option<SwitchMount>,
    mount_slider: Option<SliderMount>,
    signal: Signal<impl Clone + PartialEq + Send + Sync + 'static>,
) -> BindSpec
where
    F: Fn(&mut WidgetTree, WidgetId) + 'static,
{
    // El registro de la vista no retiene una segunda copia de un secreto.
    let initial = if signal.is_sensitive() {
        String::new()
    } else {
        initial
    };
    let expression_signal = signal.clone();
    let subscription_signal = signal.clone();
    let condition_signal = (&signal as &dyn Any)
        .downcast_ref::<Signal<bool>>()
        .cloned();
    BindSpec {
        name,
        mount: std::rc::Rc::new(mount),
        mount_editor,
        editor_change,
        mount_checkbox,
        mount_switch,
        mount_slider,
        initial,
        expression_value: std::sync::Arc::new(move || hot_expr_value(expression_signal.get())),
        subscribe_expression: std::sync::Arc::new(move |mut callback| {
            subscription_signal.subscribe(move |_| callback())
        }),
        condition_signal,
        signal: std::sync::Arc::new(signal),
    }
}

/// Construye una señal derivada de una condición y la ata al ciclo de vida
/// del scope que la contiene.
#[doc(hidden)]
pub fn derived_condition_signal(
    initial: bool,
    scope: &Scope,
    subscribe: impl FnOnce(Signal<bool>) -> Vec<engine::state::Subscription>,
) -> Signal<bool> {
    let signal = Signal::new(initial);
    let subscriptions = subscribe(signal.clone());
    scope.on_cleanup(move || {
        for mut subscription in subscriptions {
            subscription.cancel();
        }
    });
    signal
}

#[cfg(debug_assertions)]
fn evaluate_expression(
    source: &str,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<Value, HotError> {
    let paths = crate::hot_expr::referenced_paths(source).map_err(|error| {
        HotError::NeedsRebuild(format!("sintaxis no reconocida por el intérprete: {error}"))
    })?;
    // Solo se leen las rutas que nombra: una fila no copia la lista entera.
    let mut values = std::collections::HashMap::new();
    for path in paths {
        let Some(bind) = binds.get(&path) else {
            return Err(HotError::NeedsRebuild(format!(
                "ruta no registrada en el binario: {path} (ruta no enlazada)"
            )));
        };
        if let Some(value) = (bind.expression_value)() {
            values.insert(path, value);
        }
    }
    let value = crate::hot_expr::evaluate(source, &values).map_err(HotError::NeedsRebuild)?;
    match value {
        crate::hot_expr::Value::Num(value) if value.is_finite() => Ok(Value::Num(value)),
        crate::hot_expr::Value::Num(_) => Err(HotError::NeedsRebuild(format!(
            "expresión fuera del subconjunto: resultado numérico no finito ({source:?})"
        ))),
        crate::hot_expr::Value::Bool(value) => Ok(Value::Bool(value)),
        crate::hot_expr::Value::Str(value) => Ok(Value::Str(value)),
    }
}

#[cfg(debug_assertions)]
fn condition_signal_from_expression(
    source: &str,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(Signal<bool>, Vec<Subscription>), HotError> {
    let initial = evaluate_expression(source, binds)?;
    let Value::Bool(initial) = initial else {
        return Err(HotError::NeedsRebuild(format!(
            "expresión fuera del subconjunto: la condición {source:?} no produce bool"
        )));
    };
    if let Some(signal) = binds
        .get(source)
        .and_then(|bind| bind.condition_signal.clone())
    {
        return Ok((signal, Vec::new()));
    }

    let paths = crate::hot_expr::referenced_paths(source).map_err(HotError::NeedsRebuild)?;
    let mut readers = std::collections::HashMap::new();
    for path in &paths {
        let bind = binds.get(path).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "expresión fuera del subconjunto: ruta no enlazada `{path}` en condición {source:?}"
            ))
        })?;
        readers.insert(path.clone(), std::sync::Arc::clone(&bind.expression_value));
    }
    let readers = std::sync::Arc::new(readers);
    let source = std::sync::Arc::<str>::from(source);
    let condition = Signal::new(initial);
    let mut subscriptions = Vec::with_capacity(paths.len());
    for path in paths {
        let bind = binds.get(&path).expect("la ruta fue validada");
        let readers = std::sync::Arc::clone(&readers);
        let source = std::sync::Arc::clone(&source);
        let condition = condition.clone();
        let callback: Box<dyn FnMut() + Send> = Box::new(move || {
            let values = readers
                .iter()
                .filter_map(|(name, read)| read().map(|value| (name.clone(), value)))
                .collect::<std::collections::HashMap<_, _>>();
            match crate::hot_expr::evaluate(&source, &values) {
                Ok(crate::hot_expr::Value::Bool(value)) => {
                    condition.set(value);
                }
                Ok(_) => eprintln!(
                    "[nui-hot] expresión fuera del subconjunto: condición {:?} dejó de ser bool",
                    source.as_ref()
                ),
                Err(reason) => eprintln!("[nui-hot] {reason}"),
            }
        });
        subscriptions.push((bind.subscribe_expression)(callback));
    }
    Ok((condition, subscriptions))
}

#[cfg(debug_assertions)]
fn registered_iterable_bind<'a>(
    source: &str,
    binds: &'a std::collections::HashMap<String, BindSpec>,
) -> Result<&'a BindSpec, HotError> {
    let paths = crate::hot_expr::referenced_paths(source).map_err(HotError::NeedsRebuild)?;
    if paths.len() != 1 || paths[0] != source {
        return Err(HotError::NeedsRebuild(format!(
            "el iterable hot debe ser una ruta simple a una señal registrada: {source:?}"
        )));
    }
    binds.get(source).ok_or_else(|| {
        HotError::NeedsRebuild(format!("ruta no registrada en el binario: {source}"))
    })
}

#[cfg(debug_assertions)]
fn resolve_changed_static_expressions(
    old: &ViewNode,
    new: &mut ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    let old_nodes = static_nodes(old);
    resolve_node_changed_expressions(new, &old_nodes, binds)
}

#[cfg(debug_assertions)]
fn resolve_flow_expression_values(
    node: &mut ViewNode,
    previous: Option<&ViewNode>,
    binds: &std::collections::HashMap<String, BindSpec>,
) {
    let previous_props = previous.map(|previous| previous.props.as_slice());
    for (prop, value) in &mut node.props {
        let Value::Expr(source) = value else {
            continue;
        };
        // `Image.src` puede producir `PathBuf`, bytes o `ImageSource`; la
        // macro aporta un lector tipado por item y el montador lo consume al
        // crear/actualizar el handle. Nunca interpretarlo como escalar IR.
        if *prop == PropName::Src {
            continue;
        }
        if let Ok(resolved) = evaluate_expression_prop(*prop, source, binds) {
            *value = resolved;
        } else if let Some(old_value) = previous_props
            .and_then(|props| {
                props
                    .iter()
                    .find_map(|(old_prop, value)| (*old_prop == *prop).then_some(value))
            })
            .filter(|old_value| !matches!(old_value, Value::Expr(_)))
        {
            *value = old_value.clone();
        }
    }

    for child in &mut node.children {
        match child {
            ViewChild::Node(child) => {
                let previous_child = previous.and_then(|previous| {
                    previous
                        .children
                        .iter()
                        .find_map(|old_child| match old_child {
                            ViewChild::Node(old_child) if old_child.key == child.key => {
                                Some(old_child)
                            }
                            _ => None,
                        })
                });
                resolve_flow_expression_values(child, previous_child, binds);
            }
            ViewChild::Component { key, props, .. } => {
                let previous_props = previous.and_then(|previous| {
                    previous
                        .children
                        .iter()
                        .find_map(|old_child| match old_child {
                            ViewChild::Component {
                                key: old_key,
                                props,
                                ..
                            } if old_key == key => Some(props.as_slice()),
                            _ => None,
                        })
                });
                for (name, value) in props {
                    let Value::Expr(source) = value else {
                        continue;
                    };
                    if let Ok(resolved) = evaluate_expression(source, binds) {
                        *value = resolved;
                    } else if let Some(old_value) = previous_props
                        .and_then(|props| {
                            props
                                .iter()
                                .find_map(|(old_name, value)| (old_name == name).then_some(value))
                        })
                        .filter(|old_value| !matches!(old_value, Value::Expr(_)))
                    {
                        *value = old_value.clone();
                    }
                }
            }
            ViewChild::If(_) | ViewChild::For(_) => {}
        }
    }
}

#[cfg(debug_assertions)]
fn static_nodes(root: &ViewNode) -> std::collections::HashMap<&str, &ViewNode> {
    fn collect<'a>(node: &'a ViewNode, out: &mut std::collections::HashMap<&'a str, &'a ViewNode>) {
        out.insert(node.key.as_str(), node);
        for child in &node.children {
            if let ViewChild::Node(child) = child {
                collect(child, out);
            }
        }
    }
    let mut nodes = std::collections::HashMap::new();
    collect(root, &mut nodes);
    nodes
}

#[cfg(debug_assertions)]
fn resolve_node_changed_expressions(
    node: &mut ViewNode,
    old_nodes: &std::collections::HashMap<&str, &ViewNode>,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    let old = old_nodes.get(node.key.as_str()).copied();
    for (prop, value) in &mut node.props {
        if let Value::Expr(source) = value {
            let source = source.clone();
            let original = Value::Expr(source.clone());
            let previous = old.and_then(|old| {
                old.props
                    .iter()
                    .find_map(|(old_prop, old_value)| (*old_prop == *prop).then_some(old_value))
            });
            if previous != Some(&original) {
                *value = evaluate_expression_prop(*prop, &source, binds)?;
            }
        }
    }
    for child in &mut node.children {
        match child {
            ViewChild::Node(child) => resolve_node_changed_expressions(child, old_nodes, binds)?,
            ViewChild::Component { key, props, .. } => {
                let previous = old.and_then(|old| {
                    old.children.iter().find_map(|child| match child {
                        ViewChild::Component {
                            key: old_key,
                            props: old_props,
                            ..
                        } if old_key == key => Some(old_props),
                        _ => None,
                    })
                });
                for (name, value) in props {
                    if let Value::Expr(source) = value {
                        let source = source.clone();
                        let original = Value::Expr(source.clone());
                        let previous_value = previous.and_then(|props| {
                            props
                                .iter()
                                .find_map(|(old_name, value)| (old_name == name).then_some(value))
                        });
                        if previous_value != Some(&original) {
                            *value = evaluate_expression(&source, binds)?;
                        }
                    }
                }
            }
            ViewChild::If(_) | ViewChild::For(_) => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn evaluate_expression_prop(
    prop: PropName,
    source: &str,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<Value, HotError> {
    let value = evaluate_expression(source, binds)?;
    let resolved = match (prop, value) {
        (
            PropName::Padding
            | PropName::Margin
            | PropName::Gap
            | PropName::Radius
            | PropName::FontSize
            | PropName::LineHeight
            | PropName::MaxLines
            | PropName::Width
            | PropName::Height
            | PropName::Grow
            | PropName::Shrink
            | PropName::MinWidth
            | PropName::MaxWidth
            | PropName::MinHeight
            | PropName::MaxHeight
            | PropName::Step
            | PropName::Min
            | PropName::Max
            | PropName::Value
            | PropName::Opacity,
            value @ Value::Num(_),
        ) => value,
        (PropName::Checked, value @ Value::Bool(_)) => value,
        (
            PropName::Text
            | PropName::Placeholder
            | PropName::Label
            | PropName::Alt
            | PropName::A11yLabel
            | PropName::Fit
            | PropName::Direction
            | PropName::Align
            | PropName::AlignSelf
            | PropName::Justify
            | PropName::Weight
            | PropName::TextAlign
            | PropName::ImeAction
            | PropName::Src,
            value @ Value::Str(_),
        ) => value,
        (
            PropName::Background
            | PropName::Color
            | PropName::CheckColor
            | PropName::BorderColor
            | PropName::PlaceholderColor
            | PropName::CaretColor
            | PropName::FocusBorderColor,
            Value::Str(color),
        ) => parse_expression_color(&color).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "expresión fuera del subconjunto: el resultado de {source:?} no es un color hexadecimal"
            ))
        })?,
        (_, _value) => {
            return Err(HotError::NeedsRebuild(format!(
                "expresión fuera del subconjunto: tipo del resultado incompatible con la prop {} ({source:?})",
                prop.as_str()
            )));
        }
    };
    Ok(resolved)
}

#[cfg(debug_assertions)]
fn parse_expression_color(source: &str) -> Option<Value> {
    let digits = source.strip_prefix('#')?;
    match digits.len() {
        6 => u32::from_str_radix(digits, 16)
            .ok()
            .map(|rgb| Value::Color(rgb, 1.0)),
        8 => {
            let value = u32::from_str_radix(digits, 16).ok()?;
            Some(Value::Color(value >> 8, (value & 0xff) as f32 / 255.0))
        }
        _ => None,
    }
}

fn hot_expr_value<T: 'static>(value: T) -> Option<crate::hot_expr::Value> {
    let value = &value as &dyn Any;
    macro_rules! number {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(value) = value.downcast_ref::<$ty>() {
                return Some(crate::hot_expr::Value::Num(*value as f64));
            })*
        };
    }
    number!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64);
    if let Some(value) = value.downcast_ref::<bool>() {
        return Some(crate::hot_expr::Value::Bool(*value));
    }
    value
        .downcast_ref::<String>()
        .cloned()
        .map(crate::hot_expr::Value::Str)
}

/// Convierte referencias escalares conocidas a valores del intérprete hot.
#[doc(hidden)]
pub trait HotValueConvert {
    /// Devuelve la representación escalar del valor.
    fn hot_value(&self) -> crate::hot_expr::Value;
}

/// Sondeo con fallback para que un campo de usuario no convertible no impida
/// compilar una aplicación consumidora de `view!`.
#[doc(hidden)]
pub trait TryIntoHotValue {
    /// Convierte el tipo cuando existe una implementación escalar.
    fn try_into_hot_value(self) -> Option<crate::hot_expr::Value>;
}

/// Wrapper local que separa el impl especializado del fallback sin solapar
/// implementaciones de traits.
#[doc(hidden)]
pub struct HotValueProbe<'a, T>(&'a T);

impl<'a, T> HotValueProbe<'a, T> {
    /// Envuelve una referencia para seleccionar conversión o fallback.
    #[must_use]
    pub fn new(value: &'a T) -> Self {
        Self(value)
    }
}

impl<T: HotValueConvert> TryIntoHotValue for HotValueProbe<'_, T> {
    fn try_into_hot_value(self) -> Option<crate::hot_expr::Value> {
        Some(HotValueConvert::hot_value(self.0))
    }
}

impl<T> TryIntoHotValue for &HotValueProbe<'_, T> {
    fn try_into_hot_value(self) -> Option<crate::hot_expr::Value> {
        None
    }
}

macro_rules! hot_value_numbers {
    ($($ty:ty),* $(,)?) => {$(
        impl HotValueConvert for $ty {
            fn hot_value(&self) -> crate::hot_expr::Value {
                crate::hot_expr::Value::Num(*self as f64)
            }
        }
    )*};
}

hot_value_numbers!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64,
);

impl HotValueConvert for bool {
    fn hot_value(&self) -> crate::hot_expr::Value {
        crate::hot_expr::Value::Bool(*self)
    }
}

impl HotValueConvert for String {
    fn hot_value(&self) -> crate::hot_expr::Value {
        crate::hot_expr::Value::Str(self.clone())
    }
}

impl HotValueConvert for str {
    fn hot_value(&self) -> crate::hot_expr::Value {
        crate::hot_expr::Value::Str(self.to_owned())
    }
}

impl HotValueConvert for &str {
    fn hot_value(&self) -> crate::hot_expr::Value {
        crate::hot_expr::Value::Str((*self).to_owned())
    }
}

impl HotValueConvert for char {
    fn hot_value(&self) -> crate::hot_expr::Value {
        crate::hot_expr::Value::Str(self.to_string())
    }
}

impl<T: HotValueConvert> HotValueConvert for Option<T> {
    fn hot_value(&self) -> crate::hot_expr::Value {
        crate::hot_expr::option(self.as_ref().map(HotValueConvert::hot_value))
    }
}

/// Lector escalar inmutable capturado por el binario para una ruta declarada.
#[doc(hidden)]
pub fn expression_value_spec(name: &'static str, value: crate::hot_expr::Value) -> BindSpec {
    let signal = Signal::new(());
    let expression_value = value.clone();
    let subscription_signal = signal.clone();
    BindSpec {
        name,
        mount: std::rc::Rc::new(|_, _| {}),
        mount_editor: None,
        editor_change: None,
        mount_checkbox: None,
        mount_switch: None,
        mount_slider: None,
        initial: String::new(),
        expression_value: std::sync::Arc::new(move || Some(expression_value.clone())),
        subscribe_expression: std::sync::Arc::new(move |mut callback| {
            subscription_signal.subscribe(move |_| callback())
        }),
        condition_signal: None,
        signal: std::sync::Arc::new(signal),
    }
}

/// Agrega rutas de expresiones al conjunto de bindings sin reemplazar señales.
#[doc(hidden)]
pub fn merge_expression_value_specs(
    binds: Vec<BindSpec>,
    expression_values: Vec<BindSpec>,
) -> Vec<BindSpec> {
    let mut names = binds
        .iter()
        .map(|bind| bind.name)
        .collect::<std::collections::HashSet<_>>();
    let mut merged = binds;
    merged.extend(
        expression_values
            .into_iter()
            .filter(|bind| names.insert(bind.name)),
    );
    merged
}

/// Convierte un valor o devuelve `None` cuando su tipo no pertenece al
/// subconjunto escalar. El `&T` explícito selecciona el impl antes del fallback.
#[macro_export]
macro_rules! try_hot_value {
    ($value:expr) => {{
        use $crate::hot::TryIntoHotValue as _;
        $crate::hot::HotValueProbe::new($value).try_into_hot_value()
    }};
}

/// Construye la entrada de acción (helper que consume la expansión de `view!`).
pub fn action_spec(name: &'static str, action: ActionFn) -> (&'static str, ActionFn) {
    (name, action)
}

/// Resumen de una aplicación de hot reload exitosa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApplyReport {
    /// Cantidad de props cambiadas aplicadas.
    pub changed_props: usize,
    /// Cantidad de subárboles agregados.
    pub added: usize,
    /// Cantidad de subárboles quitados (sus raíces).
    pub removed: usize,
    /// Cantidad de padres reordenados.
    pub reordered: usize,
}

impl ApplyReport {
    /// `true` si el apply no tuvo ningún efecto.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        *self == Self::default()
    }
}

/// Error de [`apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotError {
    /// La IR nueva no se puede aplicar sin remontar la vista.
    NeedsRebuild(String),
    /// La vista no está registrada (nunca se montó en este hilo).
    UnknownView(String),
}

impl fmt::Display for HotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedsRebuild(reason) => write!(f, "hace falta remontar: {reason}"),
            Self::UnknownView(view) => write!(f, "vista no registrada: {view:?}"),
        }
    }
}

impl std::error::Error for HotError {}

/// Instala el transporte TCP de hot reload cuando hay una dirección configurada.
///
/// El cliente reconecta automáticamente; los cambios se aplican desde `on_frame`.
pub fn install(config: &mut engine::EngineConfig) {
    #[cfg(all(debug_assertions, target_os = "android"))]
    {
        match Command::new("/system/bin/getprop")
            .arg("debug.nui.hot_addr")
            .output()
        {
            Ok(output) if output.status.success() => {
                let value = String::from_utf8_lossy(&output.stdout);
                if let Some(addr) = parse_getprop_hot_addr(&value) {
                    install_at(config, addr);
                } else {
                    eprintln!("[nui-hot] debug.nui.hot_addr está vacía; hot reload desactivado");
                }
            }
            Ok(output) => eprintln!(
                "[nui-hot] getprop terminó con {:?}; hot reload desactivado",
                output.status.code()
            ),
            Err(error) => eprintln!("[nui-hot] no se pudo ejecutar getprop: {error}"),
        }
    }
    #[cfg(all(debug_assertions, not(target_os = "android")))]
    if let Ok(addr) = std::env::var("NUI_HOT_RELOAD_ADDR") {
        install_at(config, addr);
    }
    #[cfg(not(debug_assertions))]
    let _ = config;
}

/// Normaliza la salida de `getprop`; una propiedad vacía no habilita el cliente.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn parse_getprop_hot_addr(output: &str) -> Option<String> {
    let addr = output.trim();
    (!addr.is_empty()).then(|| addr.to_owned())
}

#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Debug, PartialEq, Eq)]
pub enum HotAddrDecision {
    Keep,
    Update(String),
    Stop,
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn decide_hot_addr(previous: &str, property_output: &str) -> HotAddrDecision {
    match parse_getprop_hot_addr(property_output) {
        None => HotAddrDecision::Stop,
        Some(next) if next == previous => HotAddrDecision::Keep,
        Some(next) => HotAddrDecision::Update(next),
    }
}

#[cfg(debug_assertions)]
struct Pending {
    session: String,
    generation: u64,
    baseline: u64,
    kind: PendingKind,
}

#[cfg(debug_assertions)]
enum PendingKind {
    Ready(u64),
    View {
        view_id: String,
        ir: String,
    },
    Asset {
        path: String,
        sha256: String,
        bytes: Arc<[u8]>,
        /// `Ok(None)` si es la versión vigente.
        decoded: Result<Option<engine::ImageData>, String>,
    },
    Error(String),
    Clear,
    Reset(u64),
}

#[cfg(debug_assertions)]
struct Transport {
    queue: Arc<Mutex<VecDeque<Pending>>>,
    writer: Arc<Mutex<Option<TcpStream>>>,
    expected_session: Option<String>,
    expected_generation: Option<u64>,
    baseline: Arc<std::sync::atomic::AtomicU64>,
    /// Última versión aplicada de cada vista. Lo demás que recuerda el hot reload
    /// es del hilo de UI y muere con él.
    views: Mutex<std::collections::HashMap<String, String>>,
    /// Última versión de cada imagen reemplazada, por ruta. Una instancia que se
    /// monte después debe mostrar esta y no la compilada.
    assets: Arc<Mutex<std::collections::HashMap<String, HotAsset>>>,
    /// Quién la atiende: solo la última configuración instalada.
    turn: std::sync::atomic::AtomicU64,
    closed: Arc<std::sync::atomic::AtomicBool>,
    _wake: engine::state::Signal<u64>,
}

/// Conexiones del proceso, por dirección. Android recrea la Activity con otro
/// hilo de UI y otra configuración sin reiniciar el proceso: abrir otra conexión
/// haría que las dos se quitaran el sitio en `nui dev`, y la vista volvería al
/// código compilado.
#[cfg(debug_assertions)]
static TRANSPORTS: Mutex<std::collections::BTreeMap<String, Arc<Transport>>> =
    Mutex::new(std::collections::BTreeMap::new());

#[cfg(debug_assertions)]
impl Transport {
    fn views(&self) -> std::collections::HashMap<String, String> {
        (self.views.lock())
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(stream) = (self.writer.lock())
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Atiende la conexión desde los frames de `config`, a partir de las vistas
    /// ya editadas.
    fn attach(self: Arc<Self>, config: &mut engine::EngineConfig) {
        use std::sync::atomic::Ordering;
        PENDING_IR.with(|pending| pending.borrow_mut().extend(self.views()));
        ACTIVE_TRANSPORT.with(|cell| *cell.borrow_mut() = Some(self.clone()));
        let turn = self.turn.fetch_add(1, Ordering::SeqCst) + 1;
        let mut previous = config.on_frame.take();
        config.on_frame = Some(Box::new(move |tree, info| {
            if self.turn.load(Ordering::SeqCst) == turn {
                pump_with(tree, &self);
            }
            previous.as_mut().is_some_and(|handler| handler(tree, info))
        }));
    }
}

#[cfg(debug_assertions)]
thread_local! { static ACTIVE_TRANSPORT: std::cell::RefCell<Option<Arc<Transport>>> = const { std::cell::RefCell::new(None) }; }

#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProtocolDecision {
    Accept,
    StaleSession,
    StaleGeneration,
    BaselineMismatch,
}

#[cfg(debug_assertions)]
const HOT_PROTOCOL_VERSION: u32 = 2;

#[cfg(debug_assertions)]
fn check_hot_protocol_version(version: u32) -> Result<(), String> {
    if version == HOT_PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(format!(
            "versión incompatible: runtime v{HOT_PROTOCOL_VERSION}, supervisor v{version}"
        ))
    }
}

#[cfg(debug_assertions)]
fn protocol_decision(
    expected_session: Option<&str>,
    expected_generation: Option<u64>,
    current_baseline: u64,
    session: &str,
    generation: u64,
    baseline: u64,
) -> ProtocolDecision {
    let identity =
        protocol_identity_decision(expected_session, expected_generation, session, generation);
    if identity != ProtocolDecision::Accept {
        identity
    } else if baseline != current_baseline {
        ProtocolDecision::BaselineMismatch
    } else {
        ProtocolDecision::Accept
    }
}

#[cfg(debug_assertions)]
fn protocol_identity_decision(
    expected_session: Option<&str>,
    expected_generation: Option<u64>,
    session: &str,
    generation: u64,
) -> ProtocolDecision {
    if expected_session.is_some_and(|expected| expected != session) {
        ProtocolDecision::StaleSession
    } else if expected_generation.is_some_and(|expected| expected != generation) {
        ProtocolDecision::StaleGeneration
    } else {
        ProtocolDecision::Accept
    }
}

#[cfg(all(test, debug_assertions))]
mod hot_protocol_tests {
    use super::{
        ProtocolDecision, check_hot_protocol_version, protocol_decision, protocol_identity_decision,
    };

    #[test]
    fn version_de_protocolo_distinta_devuelve_diagnostico_claro() {
        assert_eq!(check_hot_protocol_version(2), Ok(()));
        assert_eq!(
            check_hot_protocol_version(1),
            Err("versión incompatible: runtime v2, supervisor v1".into())
        );
    }

    #[test]
    fn mensajes_de_sesion_y_generacion_anterior_se_descartan() {
        assert_eq!(
            protocol_decision(Some("sesion-nueva"), Some(3), 4, "sesion-vieja", 2, 4),
            ProtocolDecision::StaleSession
        );
        assert_eq!(
            protocol_decision(Some("sesion-nueva"), Some(3), 4, "sesion-nueva", 2, 4),
            ProtocolDecision::StaleGeneration
        );
    }

    #[test]
    fn baseline_distinto_pide_reset_y_baseline_restaurado_acepta() {
        assert_eq!(
            protocol_decision(Some("sesion"), Some(3), 5, "sesion", 3, 4),
            ProtocolDecision::BaselineMismatch
        );
        assert_eq!(
            protocol_decision(Some("sesion"), Some(3), 0, "sesion", 3, 0),
            ProtocolDecision::Accept
        );
    }

    #[test]
    fn readiness_confirma_sesion_y_generacion_antes_de_comparar_baseline() {
        assert_eq!(
            protocol_identity_decision(Some("sesion-nueva"), Some(3), "sesion-nueva", 3),
            ProtocolDecision::Accept
        );
        assert_eq!(
            protocol_identity_decision(Some("sesion-nueva"), Some(3), "sesion-vieja", 3),
            ProtocolDecision::StaleSession
        );
        assert_eq!(
            protocol_identity_decision(Some("sesion-nueva"), Some(3), "sesion-nueva", 2),
            ProtocolDecision::StaleGeneration
        );
        assert_eq!(
            protocol_decision(Some("sesion-nueva"), Some(3), 0, "sesion-nueva", 3, 1),
            ProtocolDecision::BaselineMismatch
        );
    }
}

#[cfg(debug_assertions)]
fn hot_protocol_identity() -> (Option<String>, Option<u64>) {
    let session = std::env::var("NUI_DEV_SESSION")
        .ok()
        .filter(|value| !value.is_empty());
    let generation = std::env::var("NUI_DEV_GENERATION")
        .ok()
        .and_then(|value| value.parse().ok());
    #[cfg(target_os = "android")]
    let session = session.or_else(|| android_hot_property("debug.nui.hot_session"));
    #[cfg(target_os = "android")]
    let generation = generation.or_else(|| {
        android_hot_property("debug.nui.hot_generation").and_then(|value| value.parse().ok())
    });
    (session, generation)
}

#[cfg(all(debug_assertions, target_os = "android"))]
fn android_hot_property(name: &str) -> Option<String> {
    Command::new("/system/bin/getprop")
        .arg(name)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(debug_assertions)]
fn parse_hot_envelope(line: &str) -> Result<(u32, String, u64, u64), String> {
    let fields = line.split_whitespace().collect::<Vec<_>>();
    match fields.as_slice() {
        ["NUI", version, session, generation, baseline] if !session.is_empty() => Ok((
            version
                .parse()
                .map_err(|_| "versión de protocolo hot inválida".to_string())?,
            (*session).to_owned(),
            generation
                .parse()
                .map_err(|_| "generación de sesión hot inválida".to_string())?,
            baseline
                .parse()
                .map_err(|_| "baseline hot inválido".to_string())?,
        )),
        _ => Err(format!(
            "sobre de hot inválido; se esperaba `NUI 2 <sesión> <generación> <baseline>`, recibido {line:?}"
        )),
    }
}

#[cfg(debug_assertions)]
fn protocol_reply(session: &str, generation: u64, baseline: u64, payload: &str) -> String {
    format!("NUI_REPLY 2 {session} {generation} {baseline} {payload}\n")
}

#[cfg(debug_assertions)]
fn protocol_decision_message(decision: ProtocolDecision) -> String {
    match decision {
        ProtocolDecision::Accept => "OK".into(),
        ProtocolDecision::StaleSession => "STALE sesión".into(),
        ProtocolDecision::StaleGeneration => "STALE generación".into(),
        ProtocolDecision::BaselineMismatch => "BASELINE".into(),
    }
}

#[cfg(debug_assertions)]
fn read_protocol_payload(
    reader: &mut std::io::BufReader<TcpStream>,
    len: usize,
) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(debug_assertions)]
/// Instala el cliente en una dirección explícita (helper para pruebas).
#[doc(hidden)]
pub fn install_at(config: &mut engine::EngineConfig, addr: impl Into<String>) {
    #[cfg(debug_assertions)]
    install_at_debug(config, addr.into());
    #[cfg(not(debug_assertions))]
    let _ = (config, addr.into());
}

#[cfg(debug_assertions)]
fn install_at_debug(config: &mut engine::EngineConfig, addr: String) {
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let wake = engine::state::Signal::new(0_u64);
    let signal = wake.clone();
    let incoming = queue.clone();
    let baseline = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let thread_baseline = baseline.clone();
    let (expected_session, expected_generation) = hot_protocol_identity();
    // Una app de Android tiene una sola, aunque `nui dev` cambie de puerto.
    let name = if cfg!(target_os = "android") {
        String::new()
    } else {
        addr.clone()
    };
    let mut transports = (TRANSPORTS.lock()).unwrap_or_else(|poison| poison.into_inner());
    let mut views = std::collections::HashMap::new();
    let mut assets = std::collections::HashMap::new();
    if let Some(transport) = transports.get(&name) {
        if !transport.closed.load(std::sync::atomic::Ordering::SeqCst)
            && transport.expected_session == expected_session
            && transport.expected_generation == expected_generation
        {
            transport.clone().attach(config);
            return;
        }
        views = transport.views();
        assets = (transport.assets.lock())
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        transport.close();
    }
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let thread_closed = closed.clone();
    let thread_session = expected_session.clone();
    let thread_generation = expected_generation;
    #[allow(unused_mut)]
    let mut endpoint = addr;
    let active_writer = Arc::new(Mutex::new(None::<TcpStream>));
    let thread_writer = active_writer.clone();
    let assets = Arc::new(Mutex::new(assets));
    let thread_assets = Arc::clone(&assets);
    let _ = thread::Builder::new()
        .name("nui-hot-tcp".into())
        .spawn(move || {
            let mut failed_attempts = 0_u32;
            while !thread_closed.load(std::sync::atomic::Ordering::SeqCst) {
                #[cfg(target_os = "android")]
                match current_android_hot_addr(&endpoint) {
                    Some(Some(updated)) => endpoint = updated,
                    Some(None) => {
                        eprintln!("[nui-hot] nui dev terminó; hot reload desactivado");
                        thread_closed.store(true, std::sync::atomic::Ordering::SeqCst);
                        break;
                    }
                    None => {}
                }
                match endpoint
                    .to_socket_addrs()
                    .ok()
                    .and_then(|mut a| a.next())
                    .and_then(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).ok())
                {
                    Some(stream) => {
                        eprintln!("[nui-hot] conectado a {endpoint}");
                        failed_attempts = 0;
                        let mut writer = match stream.try_clone() {
                            Ok(s) => s,
                            Err(e) => {
                                failed_attempts = failed_attempts.saturating_add(1);
                                if should_log_connection_failure(failed_attempts) {
                                    log_net(&e);
                                }
                                thread::sleep(retry_delay(failed_attempts));
                                continue;
                            }
                        };
                        if let Ok(stored_writer) = writer.try_clone() {
                            *thread_writer.lock().unwrap_or_else(|p| p.into_inner()) =
                                Some(stored_writer);
                        }
                        let mut reader = std::io::BufReader::new(stream);
                        loop {
                            let mut envelope = String::new();
                            if reader.read_line(&mut envelope).unwrap_or(0) == 0 {
                                break;
                            }
                            let (version, session, generation, message_baseline) =
                                match parse_hot_envelope(&envelope) {
                                    Ok(envelope) => envelope,
                                    Err(error) => {
                                        let reply_baseline = thread_baseline
                                            .load(std::sync::atomic::Ordering::SeqCst);
                                        let _ = writer.write_all(
                                            protocol_reply(
                                                "_",
                                                0,
                                                reply_baseline,
                                                &format!("PROTOCOL_ERROR {error}"),
                                            )
                                            .as_bytes(),
                                        );
                                        let _ = writer.flush();
                                        if envelope.starts_with("NUI ") {
                                            break;
                                        }
                                        continue;
                                    }
                                };
                            if let Err(error) = check_hot_protocol_version(version) {
                                let reply_baseline =
                                    thread_baseline.load(std::sync::atomic::Ordering::SeqCst);
                                let _ = writer.write_all(
                                    protocol_reply(
                                        &session,
                                        generation,
                                        reply_baseline,
                                        &format!("PROTOCOL_ERROR {error}"),
                                    )
                                    .as_bytes(),
                                );
                                let _ = writer.flush();
                                break;
                            }
                            let mut header = String::new();
                            if reader.read_line(&mut header).unwrap_or(0) == 0 {
                                break;
                            }
                            let mut parts = header.split_whitespace();
                            let command = parts.next().unwrap_or("");
                            let current_baseline =
                                thread_baseline.load(std::sync::atomic::Ordering::SeqCst);
                            let decision = protocol_decision(
                                thread_session.as_deref(),
                                thread_generation,
                                current_baseline,
                                &session,
                                generation,
                                message_baseline,
                            );
                            if command == "SAVE" {
                                // `SAVE` o `SAVE <len>` seguido de una lista de
                                // identidades sensibles, una por línea.
                                let protected = match parts.next() {
                                    None => Some(String::new()),
                                    Some(len) => len
                                        .parse::<usize>()
                                        .ok()
                                        .filter(|len| *len <= 1024 * 1024)
                                        .and_then(|len| read_protocol_payload(&mut reader, len))
                                        .and_then(|bytes| String::from_utf8(bytes).ok()),
                                };
                                let Some(protected) = protected else {
                                    // Sin la lista no es seguro guardar.
                                    eprintln!("[nui-hot] SAVE inválido; se cerrará la conexión");
                                    break;
                                };
                                if decision != ProtocolDecision::Accept {
                                    let payload = protocol_decision_message(decision);
                                    let _ = writer.write_all(
                                        protocol_reply(
                                            &session,
                                            generation,
                                            current_baseline,
                                            &payload,
                                        )
                                        .as_bytes(),
                                    );
                                    let _ = writer.flush();
                                    continue;
                                }
                                // El supervisor terminará este proceso tras
                                // recibir SAVED; adelanta escrituras de dominio
                                // que sigan pendientes además del hot snapshot.
                                crate::app::flush_persistence();
                                protect_save(protected.lines().map(str::to_owned));
                                let count = save_kept_state();
                                let _ = writer.write_all(
                                    protocol_reply(
                                        &session,
                                        generation,
                                        current_baseline,
                                        &format!("SAVED {count}"),
                                    )
                                    .as_bytes(),
                                );
                                let _ = writer.flush();
                                continue;
                            }
                            let pending = match command {
                                "READY" => {
                                    let nonce = parts.next().and_then(|value| value.parse().ok());
                                    if parts.next().is_some() {
                                        None
                                    } else {
                                        nonce.map(|nonce| Pending {
                                            session: session.clone(),
                                            generation,
                                            baseline: message_baseline,
                                            kind: PendingKind::Ready(nonce),
                                        })
                                    }
                                }
                                "VIEW" => {
                                    let id = parts.next().unwrap_or("").to_string();
                                    let len = parts.next().and_then(|n| n.parse::<usize>().ok());
                                    if id.is_empty()
                                        || parts.next().is_some()
                                        || len.is_none_or(|len| len > 16 * 1024 * 1024)
                                    {
                                        None
                                    } else {
                                        read_protocol_payload(&mut reader, len.unwrap())
                                            .and_then(|bytes| String::from_utf8(bytes).ok())
                                            .map(|ir| PendingKind::View { view_id: id, ir })
                                    }
                                    .map(|kind| Pending {
                                        session: session.clone(),
                                        generation,
                                        baseline: message_baseline,
                                        kind,
                                    })
                                }
                                "ERROR" => {
                                    let len = parts.next().and_then(|n| n.parse::<usize>().ok());
                                    if parts.next().is_some()
                                        || len.is_none_or(|len| len > 1024 * 1024)
                                    {
                                        None
                                    } else {
                                        read_protocol_payload(&mut reader, len.unwrap())
                                            .and_then(|bytes| String::from_utf8(bytes).ok())
                                            .map(PendingKind::Error)
                                    }
                                    .map(|kind| Pending {
                                        session: session.clone(),
                                        generation,
                                        baseline: message_baseline,
                                        kind,
                                    })
                                }
                                "ASSET" => {
                                    let asset_header =
                                        match ui_view::hot_asset::parse_header(&header) {
                                            Ok(header) => header,
                                            Err(error) => {
                                                eprintln!(
                                                    "[nui-hot] trama ASSET inválida; se cerrará \
                                                     la conexión: {error}"
                                                );
                                                break;
                                            }
                                        };
                                    let mut path_bytes = vec![0; asset_header.path_len];
                                    let mut bytes = vec![0; asset_header.payload_len];
                                    if reader.read_exact(&mut path_bytes).is_err()
                                        || reader.read_exact(&mut bytes).is_err()
                                    {
                                        break;
                                    }
                                    let path = String::from_utf8(path_bytes).unwrap_or_default();
                                    let current = (thread_assets.lock())
                                        .unwrap_or_else(|poison| poison.into_inner())
                                        .get(&path)
                                        .cloned();
                                    let decoded = decode_hot_asset(
                                        current.as_ref(),
                                        &path,
                                        &asset_header.sha256,
                                        &bytes,
                                    );
                                    Some(Pending {
                                        session: session.clone(),
                                        generation,
                                        baseline: message_baseline,
                                        kind: PendingKind::Asset {
                                            path,
                                            sha256: asset_header.sha256,
                                            bytes: bytes.into(),
                                            decoded,
                                        },
                                    })
                                }
                                "CLEAR" if parts.next().is_none() => Some(Pending {
                                    session: session.clone(),
                                    generation,
                                    baseline: message_baseline,
                                    kind: PendingKind::Clear,
                                }),
                                "RESET" => {
                                    let target = parts.next().and_then(|value| value.parse().ok());
                                    if parts.next().is_some() {
                                        None
                                    } else {
                                        target.map(|target| Pending {
                                            session: session.clone(),
                                            generation,
                                            baseline: message_baseline,
                                            kind: PendingKind::Reset(target),
                                        })
                                    }
                                }
                                _ => {
                                    // Extensión compatible: los clientes nuevos ignoran
                                    // comandos desconocidos sin cerrar el socket.
                                    None
                                }
                            };
                            if let Some(pending) = pending {
                                let decision = if matches!(&pending.kind, PendingKind::Ready(_)) {
                                    protocol_identity_decision(
                                        thread_session.as_deref(),
                                        thread_generation,
                                        &session,
                                        generation,
                                    )
                                } else {
                                    decision
                                };
                                if decision != ProtocolDecision::Accept {
                                    let payload = protocol_decision_message(decision);
                                    if matches!(
                                        &pending.kind,
                                        PendingKind::Ready(_)
                                            | PendingKind::View { .. }
                                            | PendingKind::Asset { .. }
                                            | PendingKind::Reset(_)
                                    ) {
                                        let _ = writer.write_all(
                                            protocol_reply(
                                                &session,
                                                generation,
                                                current_baseline,
                                                &payload,
                                            )
                                            .as_bytes(),
                                        );
                                        let _ = writer.flush();
                                    }
                                    continue;
                                }
                                incoming
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .push_back(pending);
                                signal.set(signal.get().wrapping_add(1));
                            } else if matches!(command, "READY" | "VIEW" | "ERROR" | "ASSET") {
                                eprintln!("[nui-hot] mensaje malformado ignorado");
                            }
                        }
                        *thread_writer.lock().unwrap_or_else(|p| p.into_inner()) = None;
                        failed_attempts = failed_attempts.saturating_add(1);
                        if should_log_connection_failure(failed_attempts) {
                            eprintln!("[nui-hot] conexión cerrada; se reintentará");
                        }
                    }
                    None => {
                        failed_attempts = failed_attempts.saturating_add(1);
                        if should_log_connection_failure(failed_attempts) {
                            eprintln!("[nui-hot] no se pudo conectar a {endpoint}");
                        }
                    }
                }
                thread::sleep(retry_delay(failed_attempts));
            }
        });
    let transport = Arc::new(Transport {
        queue,
        writer: active_writer,
        expected_session,
        expected_generation,
        baseline,
        views: Mutex::new(views),
        assets,
        turn: std::sync::atomic::AtomicU64::new(0),
        closed,
        _wake: wake,
    });
    transports.insert(name, transport.clone());
    transport.attach(config);
}

/// Lee la dirección vigente del proceso de desarrollo en Android.
/// `Some(None)` significa que nui dev limpió la propiedad y el cliente debe salir.
#[cfg(all(debug_assertions, target_os = "android"))]
fn current_android_hot_addr(_previous: &str) -> Option<Option<String>> {
    let output = Command::new("/system/bin/getprop")
        .arg("debug.nui.hot_addr")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        match decide_hot_addr(_previous, &String::from_utf8_lossy(&output.stdout)) {
            HotAddrDecision::Keep => Some(_previous.to_owned()),
            HotAddrDecision::Update(addr) => Some(addr),
            HotAddrDecision::Stop => None,
        },
    )
}

/// Espera de reconexión: 100 ms, duplicándose hasta 30 s.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn retry_delay(failed_attempt: u32) -> Duration {
    let shift = failed_attempt.saturating_sub(1).min(9);
    Duration::from_millis((100_u64 << shift).min(30_000))
}

/// Evita inundar logcat: informa el primer fallo y luego cada décimo.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn should_log_connection_failure(failed_attempt: u32) -> bool {
    failed_attempt == 1 || failed_attempt.is_multiple_of(10)
}

#[cfg(debug_assertions)]
fn log_net(error: &dyn fmt::Display) {
    eprintln!("[nui-hot] error de red: {error}");
}

/// Procesa las solicitudes recibidas en el hilo UI. Disponible para pruebas sin GPU.
#[doc(hidden)]
pub fn pump(tree: &mut WidgetTree) -> usize {
    #[cfg(debug_assertions)]
    {
        ACTIVE_TRANSPORT.with(|cell| {
            cell.borrow()
                .clone()
                .map_or(0, |transport| pump_with(tree, &transport))
        })
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = tree;
        0
    }
}

#[cfg(debug_assertions)]
fn pump_with(tree: &mut WidgetTree, transport: &Transport) -> usize {
    let pending = {
        let mut queue = transport.queue.lock().unwrap_or_else(|p| p.into_inner());
        queue.drain(..).collect::<Vec<_>>()
    };
    let count = pending.len();
    for message in pending {
        let Pending {
            session,
            generation,
            baseline: message_baseline,
            kind,
        } = message;
        let current_baseline = transport.baseline.load(std::sync::atomic::Ordering::SeqCst);
        let identity_only = matches!(&kind, PendingKind::Ready(_));
        let decision = if identity_only {
            protocol_identity_decision(
                transport.expected_session.as_deref(),
                transport.expected_generation,
                &session,
                generation,
            )
        } else {
            protocol_decision(
                transport.expected_session.as_deref(),
                transport.expected_generation,
                current_baseline,
                &session,
                generation,
                message_baseline,
            )
        };
        if decision != ProtocolDecision::Accept {
            if matches!(
                &kind,
                PendingKind::Ready(_)
                    | PendingKind::View { .. }
                    | PendingKind::Asset { .. }
                    | PendingKind::Reset(_)
            ) {
                write_protocol_reply(
                    transport,
                    &session,
                    generation,
                    current_baseline,
                    &protocol_decision_message(decision),
                );
            }
            continue;
        }
        match kind {
            PendingKind::Ready(nonce) => {
                write_protocol_reply(
                    transport,
                    &session,
                    generation,
                    current_baseline,
                    &format!("READY {nonce}"),
                );
            }
            PendingKind::View { view_id, ir } => {
                let reply = match apply(tree, &view_id, &ir) {
                    Ok(report) => {
                        let next_baseline = current_baseline.wrapping_add(1);
                        transport
                            .baseline
                            .store(next_baseline, std::sync::atomic::Ordering::SeqCst);
                        (transport.views.lock())
                            .unwrap_or_else(|poison| poison.into_inner())
                            .insert(view_id.clone(), ir);
                        write_protocol_reply(
                            transport,
                            &session,
                            generation,
                            next_baseline,
                            &format!(
                                "OK {} {} {} {} {}",
                                view_id,
                                report.changed_props,
                                report.added,
                                report.removed,
                                report.reordered
                            ),
                        );
                        continue;
                    }
                    Err(HotError::NeedsRebuild(reason)) => {
                        format!("REBUILD {} {}", view_id, reason.replace(['\r', '\n'], " "))
                    }
                    Err(HotError::UnknownView(_)) => {
                        format!("REBUILD {} vista no registrada", view_id)
                    }
                };
                write_protocol_reply(transport, &session, generation, current_baseline, &reply);
            }
            PendingKind::Asset {
                path,
                sha256,
                bytes,
                decoded,
            } => {
                let applied = decoded.and_then(|data| {
                    // Se conserva hasta el final para que todas las instancias
                    // compartan la carga y la muestren en este mismo frame.
                    let _decoded = data.map(|data| crate::image::DecodedImage::new(&bytes, data));
                    let asset = HotAsset {
                        sha256: sha256.clone(),
                        bytes: Arc::clone(&bytes),
                    };
                    // Antes de tocar las instancias: al recargarse consultan
                    // la versión vigente.
                    (transport.assets.lock())
                        .unwrap_or_else(|poison| poison.into_inner())
                        .insert(path.clone(), asset);
                    apply_hot_asset(tree, &path, &sha256, bytes)
                });
                let payload = match applied {
                    Ok(updated) => format!("ASSET_OK {sha256} {updated}"),
                    Err(reason) => format!("ASSET_REJECT {}", reason.replace(['\r', '\n'], " ")),
                };
                write_protocol_reply(transport, &session, generation, current_baseline, &payload);
            }
            PendingKind::Error(text) => {
                crate::hot_overlay::show(tree, &text);
            }
            PendingKind::Clear => {
                crate::hot_overlay::clear(tree);
            }
            PendingKind::Reset(target) => {
                transport
                    .baseline
                    .store(target, std::sync::atomic::Ordering::SeqCst);
                write_protocol_reply(transport, &session, generation, target, "RESET_OK");
            }
        }
    }
    count
}

#[cfg(debug_assertions)]
fn write_protocol_reply(
    transport: &Transport,
    session: &str,
    generation: u64,
    baseline: u64,
    payload: &str,
) {
    if let Some(writer) = transport
        .writer
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_mut()
        && let Err(error) =
            writer.write_all(protocol_reply(session, generation, baseline, payload).as_bytes())
    {
        log_net(&error);
    }
}

/// Inyecta una solicitud en la cola activa (solo para pruebas de transporte).
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn enqueue_for_test(view_id: impl Into<String>, ir: impl Into<String>) {
    ACTIVE_TRANSPORT.with(|cell| {
        if let Some(transport) = cell.borrow().as_ref() {
            transport
                .queue
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_back(Pending {
                    session: transport
                        .expected_session
                        .clone()
                        .unwrap_or_else(|| "test".into()),
                    generation: transport.expected_generation.unwrap_or(0),
                    baseline: transport.baseline.load(std::sync::atomic::Ordering::SeqCst),
                    kind: PendingKind::View {
                        view_id: view_id.into(),
                        ir: ir.into(),
                    },
                });
        }
    });
}

/// Registra (o actualiza) una vista montada.
///
/// Registra una instancia recién montada. Cada ejecución de la misma macro
/// conserva un registro independiente; el Scope retira su instancia al desmontar.
/// En release es un no-op.
pub fn register_view(registration: ViewRegistration, tree: &mut WidgetTree) {
    #[cfg(debug_assertions)]
    register_impl(registration, tree);
    #[cfg(not(debug_assertions))]
    {
        let _ = (registration, tree);
    }
}

/// Asigna una identidad distinta a cada ejecución de `view!`.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn next_view_instance_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Reserva una identidad para una fila o rama dinámica concreta.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn next_flow_owner_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Registra un nodo montado dentro de un bloque reactivo. Las keys se
/// conservan por plantilla y pueden corresponder a varias instancias del
/// mismo `for`; el scope elimina cada id al desmontar su rama/item.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn register_dynamic_node(
    view_id: &'static str,
    instance_id: u64,
    key: &str,
    tree: &mut WidgetTree,
    tree_id: TreeId,
    widget: WidgetId,
    scope: &Scope,
) {
    let mut update_existing = false;
    VIEWS.with(|views| {
        if let Some(entry) = views.borrow_mut().get_mut(view_id).and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry.instance_id == instance_id)
        }) {
            entry
                .flow_keys
                .entry(key.to_string())
                .or_default()
                .entry(tree_id)
                .or_default()
                .push(widget);
            update_existing = true;
        }
    });
    if !update_existing {
        PENDING_FLOW_KEYS.with(|pending| {
            pending
                .borrow_mut()
                .entry((view_id.to_string(), instance_id))
                .or_default()
                .entry(key.to_string())
                .or_default()
                .entry(tree_id)
                .or_default()
                .push(widget);
        });
    }
    let _ = tree;
    let view_id = view_id.to_string();
    let key = key.to_string();
    scope.on_release(move || unregister_dynamic_node(&view_id, instance_id, &key, tree_id, widget));
}

#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn register_dynamic_button(
    view_id: &'static str,
    instance_id: u64,
    key: &str,
    tree: &mut WidgetTree,
    handle: ButtonHandleRef,
    scope: &Scope,
) {
    let widget = handle.borrow().id();
    let tree_id = tree.id();
    let inserted = VIEWS.with(|views| {
        if let Some(entry) = views.borrow_mut().get_mut(view_id).and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry.instance_id == instance_id)
        }) {
            entry
                .dynamic_buttons
                .entry(key.to_string())
                .or_default()
                .push(handle.clone());
            true
        } else {
            false
        }
    });
    if !inserted {
        PENDING_DYNAMIC_BUTTONS.with(|pending| {
            pending
                .borrow_mut()
                .entry((view_id.to_string(), instance_id))
                .or_default()
                .entry(key.to_string())
                .or_default()
                .push(handle);
        });
    }
    let view_id = view_id.to_string();
    let key = key.to_string();
    scope.on_release(move || {
        unregister_dynamic_button(&view_id, instance_id, &key, tree_id, widget)
    });
}

#[cfg(debug_assertions)]
fn unregister_dynamic_button(
    view_id: &str,
    instance_id: u64,
    key: &str,
    tree_id: TreeId,
    widget: WidgetId,
) {
    let remove_from = |map: &mut std::collections::HashMap<String, Vec<ButtonHandleRef>>| {
        if let Some(handles) = map.get_mut(key) {
            handles.retain(|handle| handle.borrow().id() != widget);
            if handles.is_empty() {
                map.remove(key);
            }
        }
    };
    let removed_pending = PENDING_DYNAMIC_BUTTONS.with(|pending| {
        let mut pending = pending.borrow_mut();
        let Some(buttons) = pending.get_mut(&(view_id.to_string(), instance_id)) else {
            return false;
        };
        remove_from(buttons);
        if buttons.is_empty() {
            pending.remove(&(view_id.to_string(), instance_id));
        }
        true
    });
    if removed_pending {
        return;
    }
    VIEWS.with(|views| {
        if let Some(entry) = views.borrow_mut().get_mut(view_id).and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry.instance_id == instance_id && entry.tree_id == tree_id)
        }) {
            remove_from(&mut entry.dynamic_buttons);
        }
    });
}

#[cfg(debug_assertions)]
fn unregister_dynamic_node(
    view_id: &str,
    instance_id: u64,
    key: &str,
    tree_id: TreeId,
    widget: WidgetId,
) {
    let remove_pending = PENDING_FLOW_KEYS.with(|pending| {
        let mut pending = pending.borrow_mut();
        let Some(keys) = pending.get_mut(&(view_id.to_string(), instance_id)) else {
            return false;
        };
        if let Some(trees) = keys.get_mut(key) {
            if let Some(ids) = trees.get_mut(&tree_id) {
                ids.retain(|id| *id != widget);
                if ids.is_empty() {
                    trees.remove(&tree_id);
                }
            }
            if trees.is_empty() {
                keys.remove(key);
            }
        }
        let empty = keys.is_empty();
        if empty {
            pending.remove(&(view_id.to_string(), instance_id));
        }
        true
    });
    if remove_pending {
        return;
    }
    VIEWS.with(|views| {
        if let Some(entry) = views.borrow_mut().get_mut(view_id).and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry.instance_id == instance_id)
        }) && let Some(trees) = entry.flow_keys.get_mut(key)
        {
            if let Some(ids) = trees.get_mut(&tree_id) {
                ids.retain(|id| *id != widget);
                if ids.is_empty() {
                    trees.remove(&tree_id);
                }
            }
            if trees.is_empty() {
                entry.flow_keys.remove(key);
            }
        }
    });
}

/// Aplica la IR textual `new_ir_text` sobre la vista `view_id` ya montada.
///
/// # Errors
/// [`HotError::UnknownView`] si la vista no está registrada.
/// [`HotError::NeedsRebuild`] si la IR es inválida, referencia un
/// `bind`/`action` no registrado o incompatible, o si el árbol ya no conserva
/// los nodos registrados. Esos casos se validan antes de mutar el árbol.
pub fn apply(
    tree: &mut WidgetTree,
    view_id: &str,
    new_ir_text: &str,
) -> Result<ApplyReport, HotError> {
    #[cfg(debug_assertions)]
    {
        // Antes de tocar el árbol, y aunque el cambio termine en rebuild: el
        // SAVE posterior ya encuentra protegidas las señales.
        if let Ok(ir) = decode(new_ir_text) {
            protect_identities(
                ir.sensitive_binds()
                    .into_iter()
                    .map(|bind| format!("{view_id}:{bind}")),
            );
        }
        let has_live = VIEWS.with(|views| {
            views
                .borrow()
                .get(view_id)
                .is_some_and(|entries| entries.iter().any(|entry| !entry.scope.disposed()))
        });
        if has_live {
            let report = apply_impl(tree, view_id, new_ir_text)?;
            // Retain the canonical IR for future mounts. Each new instance
            // is reconciled with its own compiled bind/action environment.
            PENDING_IR.with(|pending| {
                pending
                    .borrow_mut()
                    .insert(view_id.to_string(), new_ir_text.to_string());
            });
            Ok(report)
        } else {
            let ir = decode(new_ir_text)
                .map_err(|error| HotError::NeedsRebuild(format!("IR inválida: {error}")))?;
            validate_nodes(&ir)?;
            PENDING_IR.with(|pending| {
                pending
                    .borrow_mut()
                    .insert(view_id.to_string(), new_ir_text.to_string());
            });
            Ok(ApplyReport::default())
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (tree, view_id, new_ir_text);
        Err(HotError::NeedsRebuild(
            "hot reload deshabilitado en release".to_string(),
        ))
    }
}

/// Identificadores de las vistas registradas en este hilo, ordenados.
#[must_use]
pub fn registered_view_ids() -> Vec<String> {
    #[cfg(debug_assertions)]
    {
        VIEWS.with(|views| {
            let mut ids: Vec<String> = views.borrow().keys().cloned().collect();
            ids.sort();
            ids
        })
    }
    #[cfg(not(debug_assertions))]
    {
        Vec::new()
    }
}

/// Id de la última vista registrada en este hilo (útil para tests y
/// herramientas; la app normalmente conoce su propio id de vista).
#[must_use]
pub fn last_registered_view_id() -> Option<String> {
    #[cfg(debug_assertions)]
    {
        LAST_VIEW.with(|last| last.borrow().clone())
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// Devuelve el handle de un botón registrado (helper para pruebas de hot reload).
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn button_handle_for_test(
    view_id: &str,
    key: &str,
) -> Option<std::rc::Rc<std::cell::RefCell<crate::controls::button::ButtonHandle>>> {
    VIEWS.with(|views| {
        views.borrow().get(view_id).and_then(|entries| {
            entries
                .iter()
                .find_map(|entry| entry.buttons.get(key).cloned())
        })
    })
}

/// Devuelve los handles de una key en todas las instancias registradas.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn button_handles_for_test(
    view_id: &str,
    key: &str,
) -> Vec<std::rc::Rc<std::cell::RefCell<crate::controls::button::ButtonHandle>>> {
    VIEWS.with(|views| {
        views
            .borrow()
            .get(view_id)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.buttons.get(key).cloned())
            .collect()
    })
}

/// Devuelve el handle de un editor registrado para las pruebas de `view!`.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn editor_handle_for_test(view_id: &str, key: &str) -> Option<EditorHandle> {
    editor_handles_for_test(view_id, key).into_iter().next()
}

/// Devuelve todos los handles de una key en las ramas y filas registradas.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn editor_handles_for_test(view_id: &str, key: &str) -> Vec<EditorHandle> {
    VIEWS.with(|views| {
        views
            .borrow()
            .get(view_id)
            .map_or_else(Vec::new, |entries| {
                fn flow_editors(
                    registry: &FlowNodeRegistry,
                    key: &str,
                    out: &mut Vec<EditorHandle>,
                ) {
                    for snapshot in registry.snapshots() {
                        if let Some(editor) = snapshot.editors.get(key) {
                            out.push(editor.clone());
                        }
                        for nested in &snapshot.nested_flows {
                            for template_nodes in &nested.handle.template_nodes {
                                flow_editors(template_nodes, key, out);
                            }
                        }
                    }
                }

                let mut out = Vec::new();
                for entry in entries {
                    if let Some(editor) = entry.editors.get(key) {
                        out.push(editor.clone());
                    }
                    for flow in &entry.flow_handles {
                        for registry in &flow.template_nodes {
                            flow_editors(registry, key, &mut out);
                        }
                    }
                }
                out
            })
    })
}

/// Devuelve el handle de un checkbox registrado para las pruebas de `view!`.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn checkbox_handle_for_test(view_id: &str, key: &str) -> Option<CheckboxHandleRef> {
    VIEWS.with(|views| {
        views.borrow().get(view_id).and_then(|entries| {
            entries
                .iter()
                .find_map(|entry| entry.checkboxes.get(key).cloned())
        })
    })
}

#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn component_scope_for_test(view_id: &str, key: &str) -> Option<Scope> {
    VIEWS.with(|views| {
        views.borrow().get(view_id)?.iter().find_map(|entry| {
            entry
                .components
                .iter()
                .find(|component| component.key == key)
                .map(|component| component.scope.clone())
        })
    })
}

#[cfg(debug_assertions)]
#[derive(Clone)]
struct ViewInstance {
    instance_id: u64,
    tree_id: TreeId,
    ir: ViewNode,
    keys: std::collections::HashMap<String, WidgetId>,
    buttons: ButtonMap,
    dynamic_buttons: DynamicButtonMap,
    editors: std::collections::HashMap<String, EditorHandle>,
    editor_refs: std::collections::HashMap<String, crate::focus::EditorRef>,
    checkboxes: CheckboxMap,
    sliders: SliderMap,
    components: Vec<ComponentInstance>,
    flow_keys: FlowKeyMap,
    binds: std::collections::HashMap<String, BindSpec>,
    actions: std::collections::HashMap<String, ActionFn>,
    back_action_slot: std::rc::Rc<std::cell::RefCell<Option<BackAction>>>,
    flow_handles: Vec<FlowHandle>,
    scope: Scope,
    store: Option<ContextStore>,
}

#[cfg(debug_assertions)]
type ButtonHandleRef = std::rc::Rc<std::cell::RefCell<crate::controls::button::ButtonHandle>>;
#[cfg(debug_assertions)]
type ButtonMap = std::collections::HashMap<String, ButtonHandleRef>;
#[cfg(debug_assertions)]
type DynamicButtonMap = std::collections::HashMap<String, Vec<ButtonHandleRef>>;
#[cfg(debug_assertions)]
type CheckboxHandleRef = std::rc::Rc<std::cell::RefCell<crate::controls::checkbox::CheckboxHandle>>;
#[cfg(debug_assertions)]
type CheckboxMap = std::collections::HashMap<String, CheckboxHandleRef>;
#[cfg(debug_assertions)]
type SwitchHandleRef = std::rc::Rc<std::cell::RefCell<crate::controls::switch::SwitchHandle>>;
#[cfg(debug_assertions)]
type SliderHandleRef = std::rc::Rc<std::cell::RefCell<crate::controls::slider::SliderHandle>>;
#[cfg(debug_assertions)]
type SliderMap = std::collections::HashMap<String, SliderHandleRef>;
#[cfg(debug_assertions)]
type FlowKeyMap =
    std::collections::HashMap<String, std::collections::HashMap<TreeId, Vec<WidgetId>>>;

#[cfg(debug_assertions)]
thread_local! {
    static VIEWS: std::cell::RefCell<std::collections::HashMap<String, Vec<ViewInstance>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static LAST_VIEW: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static PENDING_FLOW_KEYS: std::cell::RefCell<std::collections::HashMap<(String, u64), FlowKeyMap>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static PENDING_DYNAMIC_BUTTONS: std::cell::RefCell<std::collections::HashMap<(String, u64), DynamicButtonMap>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static PENDING_IR: std::cell::RefCell<std::collections::HashMap<String, String>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static PENDING_COMPONENTS: std::cell::RefCell<std::collections::HashMap<(String, u64), Vec<ComponentInstance>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static PENDING_FLOW_COMPONENTS: std::cell::RefCell<std::collections::HashMap<u64, Vec<ComponentInstance>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(debug_assertions)]
fn editor_widget_id(editor: &EditorHandle) -> WidgetId {
    match editor {
        EditorHandle::TextField(handle) => handle.borrow().id(),
        EditorHandle::TextArea(handle) => handle.borrow().id(),
    }
}

#[cfg(debug_assertions)]
fn is_widget_within(tree: &WidgetTree, widget: WidgetId, root: WidgetId) -> bool {
    let mut current = Some(widget);
    while let Some(id) = current {
        if id == root {
            return true;
        }
        current = tree.parent(id);
    }
    false
}

/// Recorre solo el subárbol de `root`: el coste no depende de cuántas vistas
/// haya montadas en el resto de la aplicación.
#[cfg(debug_assertions)]
fn visit_subtree(tree: &WidgetTree, root: WidgetId, mut visit: impl FnMut(WidgetId)) {
    if !tree.contains(root) {
        return;
    }
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        visit(id);
        pending.extend_from_slice(tree.children(id));
    }
}

#[cfg(debug_assertions)]
fn named_editors(tree: &WidgetTree, root: WidgetId) -> Vec<(EditorName, EditorHandle)> {
    let mut found = Vec::new();
    LIVE_EDITORS.with(|editors| {
        EDITOR_NAMES.with(|names| {
            let (editors, names) = (editors.borrow(), names.borrow());
            visit_subtree(tree, root, |id| {
                let id = (tree.id(), id);
                if let (Some(name), Some(editor)) = (names.get(&id), editors.get(&id)) {
                    found.push((name.clone(), editor.clone()));
                }
            });
        });
    });
    found
}

/// Estado de un componente que pasa al que lo sustituye.
#[cfg(debug_assertions)]
#[derive(Default)]
struct ComponentState {
    editors: Vec<(EditorHandle, EditorState)>,
    scrolls: Vec<(
        std::rc::Rc<crate::restore::scroll::LiveScroll>,
        crate::restore::scroll::CarriedScroll,
    )>,
}

/// Empareja uno a uno por identidad. Lo que aparece más de una vez, de un lado o
/// del otro, no se empareja: `repeated` recibe el nuevo.
#[cfg(debug_assertions)]
fn match_instances<K: Clone, A, B>(
    before: Vec<(K, A)>,
    now: Vec<(K, B)>,
    hash: impl Fn(&K) -> u64,
    same: impl Fn(&K, &K) -> bool,
    mut repeated: impl FnMut(&K),
) -> Vec<(A, B)> {
    let mut by_hash = std::collections::HashMap::<u64, Vec<usize>>::new();
    for (index, (name, _)) in before.iter().enumerate() {
        by_hash.entry(hash(name)).or_default().push(index);
    }
    let mut claims = vec![Vec::new(); before.len()];
    for (index, (name, _)) in now.iter().enumerate() {
        let found = (by_hash.get(&hash(name)).into_iter().flatten())
            .filter(|before_index| same(&before[**before_index].0, name))
            .collect::<Vec<_>>();
        for before_index in &found {
            claims[**before_index].push((index, found.len() == 1));
        }
        if found.len() > 1 {
            repeated(name);
        }
    }
    let mut now = now.into_iter().map(Some).collect::<Vec<_>>();
    let mut matches = Vec::new();
    for ((name, before), claims) in before.into_iter().zip(claims) {
        match claims.as_slice() {
            [(index, true)] => {
                if let Some((_, now)) = now[*index].take() {
                    matches.push((before, now));
                }
            }
            [] | [_] => {}
            _ => repeated(&name),
        }
    }
    matches
}

#[cfg(debug_assertions)]
type ScrollName = (
    Option<std::rc::Rc<crate::identity::Identity>>,
    std::rc::Rc<str>,
);

/// Editores y scrolls con identidad bajo una raíz. No copia su contenido.
#[cfg(debug_assertions)]
struct ComponentParts {
    editors: Vec<(EditorName, EditorHandle)>,
    scrolls: Vec<(ScrollName, std::rc::Rc<crate::restore::scroll::LiveScroll>)>,
}

#[cfg(debug_assertions)]
impl ComponentParts {
    fn of(tree: &WidgetTree, root: WidgetId) -> Self {
        let mut scrolls = Vec::new();
        LIVE_SCROLLS.with(|live| {
            let live = live.borrow();
            visit_subtree(tree, root, |id| {
                if let Some(live) = live.get(&(tree.id(), id)) {
                    let name = (live.instance.clone(), live.key.clone());
                    scrolls.push((name, live.scroll.clone()));
                }
            });
        });
        Self {
            editors: named_editors(tree, root),
            scrolls,
        }
    }

    /// Descarta lo que está en listas que comparten identidad con otra. Solo
    /// vale antes de montar el componente nuevo, que las repite todas.
    fn unambiguous(mut self) -> Self {
        use crate::identity::Identity;
        (self.editors).retain(|(name, _)| !Identity::in_repeated_list(name.instance.as_ref()));
        (self.scrolls).retain(|((instance, _), _)| !Identity::in_repeated_list(instance.as_ref()));
        self
    }
}

/// Toma el estado del componente anterior para el nuevo. Los dos están
/// montados: así se sabe qué editores nuevos son sensibles antes de copiar nada.
#[cfg(debug_assertions)]
fn take_component_state(
    tree: &WidgetTree,
    before: ComponentParts,
    new_root: WidgetId,
    focus: bool,
) -> ComponentState {
    use crate::identity::Identity;
    let now = ComponentParts::of(tree, new_root);
    let mut ambiguous = std::collections::HashSet::new();
    let editors = match_instances(
        before.editors,
        now.editors,
        EditorName::hash,
        EditorName::same,
        |name| {
            ambiguous.insert((name.view_id.clone(), name.key.clone()));
        },
    );
    for (view_id, key) in ambiguous {
        eprintln!(
            "[nui-hot] varias instancias de {key:?} ({view_id}) comparten identidad: no se \
             restaura su edición; montalas con `ui.with_key`"
        );
    }
    let scrolls = match_instances(
        before.scrolls,
        now.scrolls,
        |(instance, _)| crate::identity::hash(instance.as_ref()),
        |a, b| a.1 == b.1 && Identity::same(a.0.as_ref(), b.0.as_ref()),
        |_| {},
    );
    ComponentState {
        editors: editors
            .into_iter()
            .map(|(old, new)| {
                let state = EditorState::take(tree, &old, &new, focus);
                (new, state)
            })
            .collect(),
        scrolls: scrolls
            .into_iter()
            .filter_map(|(old, new)| Some((new, old.take(tree)?)))
            .collect(),
    }
}

/// Señales `String` creadas por los componentes montados bajo `root`.
#[cfg(debug_assertions)]
fn local_text_signals(
    tree: &WidgetTree,
    root: WidgetId,
    own: &[HotLocalSignal],
) -> std::collections::HashSet<usize> {
    let address = |signal: &HotLocalSignal| Some(signal.signal::<String>()?.state_address());
    let mut found = own
        .iter()
        .filter_map(address)
        .collect::<std::collections::HashSet<_>>();
    LIVE_COMPONENTS.with(|components| {
        let components = components.borrow();
        visit_subtree(tree, root, |id| {
            for live in components.get(&(tree.id(), id)).into_iter().flatten() {
                found.extend(live.signals.iter().filter_map(address));
            }
        });
    });
    found
}

/// Señales de los componentes interiores de `root`, sin el propio componente.
#[cfg(debug_assertions)]
fn inner_component_signals(tree: &WidgetTree, owner: &ComponentInstance) -> Rebuild {
    let own = owner.scope.identity();
    let mut pending = std::collections::HashMap::<u64, Vec<LiveComponent>>::new();
    LIVE_COMPONENTS.with(|components| {
        let components = components.borrow();
        visit_subtree(tree, owner.root, |id| {
            for live in components.get(&(tree.id(), id)).into_iter().flatten() {
                let instance = live.instance.as_ref();
                if !crate::identity::Identity::same(instance, own.as_ref())
                    && !crate::identity::Identity::in_repeated_list(instance)
                {
                    pending
                        .entry(crate::identity::hash(live.instance.as_ref()))
                        .or_default()
                        .push(live.clone());
                }
            }
        });
    });
    Rebuild {
        pending,
        mismatch: None,
    }
}

#[cfg(debug_assertions)]
fn stage_component_with_props(
    tree: &mut WidgetTree,
    old: &ComponentInstance,
    props: &[(String, Value)],
    owner_scope: &Scope,
    store: Option<&ContextStore>,
    constructor: HotComponentCtor,
) -> Result<(WidgetId, Scope, Vec<HotLocalSignal>), HotError> {
    let focused = tree.focused();
    let before = ComponentParts::of(tree, old.root).unambiguous();
    let signals_before = local_text_signals(tree, old.root, &old.local_signals);
    let inner = inner_component_signals(tree, old);
    let mut staged = construct_component(
        tree,
        old,
        props,
        owner_scope,
        store,
        constructor,
        Some(&old.local_signals),
        inner,
    )?;
    if let Some(reason) = staged
        .mismatch
        .take()
        .or_else(|| staged.inner_mismatch.take())
    {
        staged.scope.dismount(tree);
        // Si solo falló un componente interior, las señales propias siguen
        // siendo válidas.
        let own = (!staged.own_mismatch).then_some(old.local_signals.as_slice());
        staged = construct_component(
            tree,
            old,
            props,
            owner_scope,
            store,
            constructor,
            own,
            Rebuild::default(),
        )?;
        eprintln!("[nui-hot] componente {} remontado: {reason}", old.name);
    }
    let StagedComponent {
        root,
        scope,
        local_signals,
        ..
    } = staged;

    let state = take_component_state(tree, before, root, tree.focused() == focused);
    let mut signals = local_text_signals(tree, root, &local_signals);
    signals.retain(|address| !signals_before.contains(address));

    // Ocupa el sitio exacto del anterior, haya lo que haya alrededor.
    if tree.contains(old.parent) {
        let mut children = tree.children(old.parent).to_vec();
        children.retain(|child| *child != root);
        let index = (children.iter())
            .position(|child| *child == old.root)
            .unwrap_or(old.index.min(children.len()));
        children.insert(index, root);
        tree.set_children(old.parent, &children);
    }
    old.scope.clone().dismount(tree);
    for (editor, state) in state.editors {
        state.give(tree, &editor, &signals);
    }
    for (scroll, position) in state.scrolls {
        scroll.give(tree, position);
    }
    track_component(&ComponentInstance {
        name: old.name.clone(),
        key: old.key.clone(),
        props: Vec::new(),
        scope: scope.clone(),
        root,
        parent: old.parent,
        index: old.index,
        local_signals: local_signals.clone(),
    });
    Ok((root, scope, local_signals))
}

#[cfg(debug_assertions)]
struct StagedComponent {
    root: WidgetId,
    scope: Scope,
    local_signals: Vec<HotLocalSignal>,
    mismatch: Option<String>,
    own_mismatch: bool,
    inner_mismatch: Option<String>,
}

/// Construye la instancia nueva junto a la anterior, que sigue montada.
#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments)]
fn construct_component(
    tree: &mut WidgetTree,
    old: &ComponentInstance,
    props: &[(String, Value)],
    owner_scope: &Scope,
    store: Option<&ContextStore>,
    constructor: HotComponentCtor,
    previous: Option<&[HotLocalSignal]>,
    inner: Rebuild,
) -> Result<StagedComponent, HotError> {
    /// Cierra la reconstrucción aunque el constructor entre en pánico.
    struct Active;
    impl Drop for Active {
        fn drop(&mut self) {
            let rebuild = REBUILDS.with(|rebuilds| rebuilds.borrow_mut().pop());
            drop(rebuild);
        }
    }

    let mut scope = owner_scope.child_component(&old.key);
    REBUILDS.with(|rebuilds| rebuilds.borrow_mut().push(inner));
    let active = Active;
    let result = {
        let mut ui = crate::UiContext::new(tree, &scope, old.parent).map_err(|error| {
            HotError::NeedsRebuild(format!(
                "no se pudo abrir el scope del componente {}: {error}",
                old.name
            ))
        })?;
        if let Some(store) = store {
            ui.set_context_store(store);
        }
        constructor(&mut ui, props, previous)
    };
    let inner_mismatch = REBUILDS.with(|rebuilds| {
        rebuilds
            .borrow_mut()
            .last_mut()
            .and_then(|rebuild| rebuild.mismatch.take())
    });
    drop(active);
    let (root, local_signals, mismatch) = match result {
        Ok(result) => result,
        Err(error) => {
            scope.dismount(tree);
            return Err(HotError::NeedsRebuild(error));
        }
    };
    if !tree.contains(root) {
        scope.dismount(tree);
        return Err(HotError::NeedsRebuild(format!(
            "el constructor del componente {} no produjo una raíz viva",
            old.name
        )));
    }
    Ok(StagedComponent {
        root,
        scope,
        local_signals,
        own_mismatch: mismatch.is_some(),
        mismatch,
        inner_mismatch,
    })
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn register_flow_component_instance(owner_id: u64, component: ComponentInstance) {
    track_component(&component);
    PENDING_FLOW_COMPONENTS.with(|pending| {
        pending
            .borrow_mut()
            .entry(owner_id)
            .or_default()
            .push(component);
    });
}

#[cfg(debug_assertions)]
fn take_flow_component_instances(owner_id: u64) -> Vec<ComponentInstance> {
    PENDING_FLOW_COMPONENTS
        .with(|pending| pending.borrow_mut().remove(&owner_id).unwrap_or_default())
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn register_component_instance(
    view_id: &'static str,
    instance_id: u64,
    component: ComponentInstance,
) {
    track_component(&component);
    let mut pending = Some(component);
    VIEWS.with(|views| {
        if let Some(entry) = views.borrow_mut().get_mut(view_id).and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry.instance_id == instance_id)
        }) {
            entry
                .components
                .push(pending.take().expect("component pending"));
        }
    });
    if let Some(component) = pending {
        PENDING_COMPONENTS.with(|components| {
            components
                .borrow_mut()
                .entry((view_id.to_owned(), instance_id))
                .or_default()
                .push(component);
        });
    }
}

#[cfg(debug_assertions)]
fn register_impl(registration: ViewRegistration, tree: &mut WidgetTree) {
    let ViewRegistration {
        view_id,
        instance_id,
        ir_text,
        keys,
        buttons,
        editors,
        editor_refs,
        checkboxes,
        #[cfg(debug_assertions)]
        sliders,
        #[cfg(debug_assertions)]
        mut components,
        binds,
        actions,
        #[cfg(debug_assertions)]
        flows,
        scope,
        store,
    } = registration;
    let Ok(ir) = decode(ir_text) else {
        debug_assert!(false, "view!: la IR emitida por la macro no decodifica");
        return;
    };
    let keys = keys
        .into_iter()
        .map(|(key, id)| (key.to_string(), id))
        .collect();
    let buttons = buttons
        .into_iter()
        .map(|(key, handle)| (key.to_string(), handle))
        .collect();
    let editors: std::collections::HashMap<String, EditorHandle> = editors
        .into_iter()
        .map(|(key, handle)| (key.to_string(), handle))
        .collect();
    name_editors(tree.id(), &scope, view_id, &editors);
    let editor_refs = editor_refs.into_iter().collect();
    let checkboxes = checkboxes
        .into_iter()
        .map(|(key, handle)| (key.to_string(), handle))
        .collect();
    #[cfg(debug_assertions)]
    let sliders = sliders
        .into_iter()
        .map(|(key, handle)| (key.to_string(), handle))
        .collect();
    let binds = binds
        .into_iter()
        .map(|bind| (bind.name.to_string(), bind))
        .collect();
    let actions = actions
        .into_iter()
        .map(|(name, action)| (name.to_string(), action))
        .collect();
    let back_action_slot =
        std::rc::Rc::new(std::cell::RefCell::new(root_back_action(&ir, &actions)));
    let active_back_action = std::rc::Rc::clone(&back_action_slot);
    let _ = crate::back::on_back(&scope, tree, move |_tree| {
        active_back_action
            .borrow()
            .as_ref()
            .is_some_and(|action| action())
    });
    let flow_keys = PENDING_FLOW_KEYS.with(|pending| {
        pending
            .borrow_mut()
            .remove(&(view_id.to_string(), instance_id))
            .unwrap_or_default()
    });
    let dynamic_buttons = PENDING_DYNAMIC_BUTTONS.with(|pending| {
        pending
            .borrow_mut()
            .remove(&(view_id.to_string(), instance_id))
            .unwrap_or_default()
    });
    components.extend(PENDING_COMPONENTS.with(|pending| {
        pending
            .borrow_mut()
            .remove(&(view_id.to_string(), instance_id))
            .unwrap_or_default()
    }));
    VIEWS.with(|views| {
        views
            .borrow_mut()
            .entry(view_id.to_string())
            .or_default()
            .push(ViewInstance {
                instance_id,
                tree_id: tree.id(),
                ir,
                keys,
                buttons,
                dynamic_buttons,
                editors,
                editor_refs,
                checkboxes,
                sliders,
                components,
                flow_keys,
                binds,
                actions,
                back_action_slot,
                flow_handles: flows,
                scope: scope.clone(),
                store,
            });
    });
    let cleanup_view_id = view_id.to_string();
    scope.on_release(move || unregister_view_instance(&cleanup_view_id, instance_id));
    LAST_VIEW.with(|last| *last.borrow_mut() = Some(view_id.to_string()));
    if let Some(pending) = PENDING_IR.with(|pending| pending.borrow().get(view_id).cloned())
        && apply_to_instance(tree, view_id, instance_id, &pending).is_ok()
    {
        // PENDING_IR is also the canonical latest IR after a successful
        // apply; retain it for subsequent instances of this view.
    } else if PENDING_IR.with(|pending| pending.borrow().contains_key(view_id)) {
        // The compiled tree remains usable, but the new instance's resolver
        // environment cannot honor the applied IR. Tell the dev host that a
        // rebuild is required rather than exposing a partial hot mount.
        eprintln!("[nui-hot] rebuild: IR vigente incompatible con esta instancia ({view_id})");
    }
}

#[cfg(debug_assertions)]
fn root_back_action(
    node: &ViewNode,
    actions: &std::collections::HashMap<String, ActionFn>,
) -> Option<BackAction> {
    let name = node.props.iter().find_map(|(prop, value)| {
        (*prop == PropName::OnBack)
            .then_some(value)
            .and_then(|value| match value {
                Value::Action(name) => Some(name.as_str()),
                _ => None,
            })
    })?;
    actions.get(name).and_then(ActionFn::back_action)
}

#[cfg(debug_assertions)]
fn unregister_view_instance(view_id: &str, instance_id: u64) {
    VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        if let Some(instances) = views.get_mut(view_id) {
            instances.retain(|instance| instance.instance_id != instance_id);
            let empty = instances.is_empty();
            if empty {
                views.remove(view_id);
            }
        }
    });
    PENDING_FLOW_KEYS.with(|pending| {
        pending
            .borrow_mut()
            .remove(&(view_id.to_string(), instance_id));
    });
}

/// Pone al día una instancia recién montada: las demás ya tienen esta versión.
#[cfg(debug_assertions)]
fn apply_to_instance(
    tree: &mut WidgetTree,
    view_id: &str,
    instance_id: u64,
    new_ir_text: &str,
) -> Result<(), HotError> {
    let entry = VIEWS
        .with(|views| {
            (views.borrow().get(view_id)?.iter())
                .find(|entry| entry.instance_id == instance_id)
                .cloned()
        })
        .ok_or_else(|| HotError::UnknownView(view_id.to_string()))?;
    let new_ir = decode(new_ir_text)
        .map_err(|error| HotError::NeedsRebuild(format!("IR inválida: {error}")))?;
    validate_instance(tree, &entry, &new_ir)?;
    apply_one_impl(tree, view_id, instance_id, new_ir_text).map(|_| ())
}

#[cfg(debug_assertions)]
fn apply_impl(
    tree: &mut WidgetTree,
    view_id: &str,
    new_ir_text: &str,
) -> Result<ApplyReport, HotError> {
    let entries = VIEWS.with(|views| {
        views
            .borrow()
            .get(view_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.tree_id == tree.id() && !entry.scope.disposed())
            .collect::<Vec<_>>()
    });
    if entries.is_empty() {
        return Err(HotError::UnknownView(view_id.to_string()));
    }
    let new_ir = decode(new_ir_text)
        .map_err(|error| HotError::NeedsRebuild(format!("IR inválida: {error}")))?;
    for entry in &entries {
        validate_instance(tree, entry, &new_ir)?;
    }
    let mut total = ApplyReport::default();
    for entry in entries {
        let report = apply_one_impl(tree, view_id, entry.instance_id, new_ir_text)?;
        total.changed_props += report.changed_props;
        total.added += report.added;
        total.removed += report.removed;
        total.reordered += report.reordered;
    }
    Ok(total)
}

#[cfg(debug_assertions)]
fn validate_instance(
    tree: &WidgetTree,
    entry: &ViewInstance,
    new_ir: &ViewNode,
) -> Result<(), HotError> {
    let mounted = entry;
    let mut aligned = entry.clone();
    // Los hermanos se miran con la vista tal como está montada.
    let siblings = (!same_structure(&mounted.ir, new_ir)).then(|| Siblings::of_view(tree, mounted));
    let order = align_flows(&mut aligned, new_ir);
    let entry = &aligned;
    validate_refs(new_ir, &entry.binds, &entry.actions, &entry.editor_refs)?;
    validate_nodes(new_ir)?;
    validate_flow_compat(&entry.ir, new_ir, &entry.binds)?;
    validate_flow_locations(&entry.ir, new_ir)?;
    validate_expr_compat(&entry.ir, new_ir, &entry.binds)?;
    let mut resolved = new_ir.clone();
    resolve_changed_static_expressions(&entry.ir, &mut resolved, &entry.binds)?;
    resolve_view_node_tokens(&mut resolved, entry.store.as_ref())
        .map_err(HotError::NeedsRebuild)?;
    validate_flow_handle_paths(tree, entry, &resolved)?;
    validate_binding_mounts(&resolved, &entry.binds)?;
    validate_changed_runtime_handles(
        tree,
        &entry.ir,
        &resolved,
        &entry.keys,
        &entry.buttons,
        &entry.editors,
        &entry.checkboxes,
        &entry.sliders,
    )?;
    if entry.scope.disposed() {
        return Err(HotError::NeedsRebuild(
            "el scope de la vista está desmontado".to_string(),
        ));
    }
    for component in &entry.components {
        if find_component_decl(new_ir, &component.key).is_some()
            && (component.scope.disposed()
                || !tree.contains(component.parent)
                || !tree.contains(component.root))
        {
            return Err(HotError::NeedsRebuild(format!(
                "la instancia {} ({}) ya no está montada",
                component.name, component.key
            )));
        }
    }
    for (key, id) in &entry.keys {
        if !tree.contains(*id) {
            return Err(HotError::NeedsRebuild(format!(
                "el nodo registrado para {key:?} ya no vive"
            )));
        }
    }
    if let Some(ids) = entry
        .flow_keys
        .values()
        .filter_map(|trees| trees.get(&tree.id()))
        .flatten()
        .find(|id| !tree.contains(**id))
    {
        return Err(HotError::NeedsRebuild(format!(
            "el nodo dinámico {ids:?} ya no vive"
        )));
    }
    let changes = diff(&entry.ir, &resolved);
    let old_root_parent = entry
        .keys
        .get(&entry.ir.key)
        .and_then(|id| tree.parent(*id))
        .or_else(|| {
            let root = tree.root()?;
            (entry.keys.get(&entry.ir.key).copied() != Some(root)).then_some(root)
        });
    if changes.added.iter().any(|added| added.parent.is_none()) && old_root_parent.is_none() {
        return Err(HotError::NeedsRebuild(
            "no hay un padre vivo para reemplazar la raíz de la vista".to_string(),
        ));
    }
    siblings.map_or(Ok(()), |siblings| {
        siblings.reordered(&order).validate(&mounted.ir, new_ir)
    })
}

#[cfg(debug_assertions)]
fn apply_one_impl(
    tree: &mut WidgetTree,
    view_id: &str,
    instance_id: u64,
    new_ir_text: &str,
) -> Result<ApplyReport, HotError> {
    let mut entry = VIEWS
        .with(|views| {
            views.borrow().get(view_id).and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.instance_id == instance_id)
                    .cloned()
            })
        })
        .ok_or_else(|| HotError::UnknownView(view_id.to_string()))?;
    let mut new_ir = decode(new_ir_text)
        .map_err(|error| HotError::NeedsRebuild(format!("IR inválida: {error}")))?;

    // --- Validación completa ANTES de mutar ---
    let siblings = (!same_structure(&entry.ir, &new_ir)).then(|| Siblings::of_view(tree, &entry));
    let order = align_flows(&mut entry, &new_ir);
    validate_refs(&new_ir, &entry.binds, &entry.actions, &entry.editor_refs)?;
    validate_nodes(&new_ir)?;
    validate_flow_compat(&entry.ir, &new_ir, &entry.binds)?;
    validate_flow_locations(&entry.ir, &new_ir)?;
    validate_flow_handle_paths(tree, &entry, &new_ir)?;
    validate_expr_compat(&entry.ir, &new_ir, &entry.binds)?;
    if entry.scope.disposed() {
        return Err(HotError::NeedsRebuild(
            "el scope de la vista está desmontado".to_string(),
        ));
    }
    for (key, id) in &entry.keys {
        if !tree.contains(*id) {
            return Err(HotError::NeedsRebuild(format!(
                "el nodo registrado para {key:?} ya no vive"
            )));
        }
    }

    resolve_changed_static_expressions(&entry.ir, &mut new_ir, &entry.binds)?;
    resolve_view_node_tokens(&mut new_ir, entry.store.as_ref()).map_err(HotError::NeedsRebuild)?;
    validate_binding_mounts(&new_ir, &entry.binds)?;
    validate_changed_runtime_handles(
        tree,
        &entry.ir,
        &new_ir,
        &entry.keys,
        &entry.buttons,
        &entry.editors,
        &entry.checkboxes,
        &entry.sliders,
    )?;
    if let Some(ids) = entry
        .flow_keys
        .values()
        .filter_map(|trees| trees.get(&tree.id()))
        .flatten()
        .find(|id| !tree.contains(**id))
    {
        return Err(HotError::NeedsRebuild(format!(
            "el nodo dinámico {ids:?} ya no vive"
        )));
    }

    let changes = diff(&entry.ir, &new_ir);
    // Padre de la raíz nueva (si cambió la key/kind de la raíz de la vista) se
    // captura ANTES de quitar nada.
    let old_root_parent = entry
        .keys
        .get(&entry.ir.key)
        .and_then(|id| tree.parent(*id))
        .or_else(|| {
            let root = tree.root()?;
            (entry.keys.get(&entry.ir.key).copied() != Some(root)).then_some(root)
        });
    if changes.added.iter().any(|added| added.parent.is_none()) && old_root_parent.is_none() {
        return Err(HotError::NeedsRebuild(
            "no hay un padre vivo para reemplazar la raíz de la vista".to_string(),
        ));
    }

    let mut new_nodes = std::collections::HashMap::new();
    index_nodes(&new_ir, &mut new_nodes);

    let mut keys = entry.keys.clone();
    let mut buttons = entry.buttons.clone();
    let mut editors = entry.editors.clone();
    let mut checkboxes = entry.checkboxes.clone();
    let mut sliders = entry.sliders.clone();
    let mut report = ApplyReport {
        reordered: changes.reordered.len(),
        ..ApplyReport::default()
    };

    let mut old_flow_templates = Vec::new();
    let mut new_flow_templates = Vec::new();
    let mut old_flow_conditions = Vec::new();
    let mut new_flow_conditions = Vec::new();
    let mut old_flow_iterables = Vec::new();
    let mut new_flow_iterables = Vec::new();
    flow_template_groups(&entry.ir, &mut old_flow_templates);
    flow_template_groups(&new_ir, &mut new_flow_templates);
    flow_conditions(&entry.ir, &mut old_flow_conditions);
    flow_conditions(&new_ir, &mut new_flow_conditions);
    flow_iterables(&entry.ir, &mut old_flow_iterables);
    flow_iterables(&new_ir, &mut new_flow_iterables);
    let mut condition_updates = Vec::with_capacity(entry.flow_handles.len());
    for (flow_index, handle) in entry.flow_handles.iter().enumerate() {
        let update = if old_flow_conditions[flow_index] != new_flow_conditions[flow_index] {
            match (
                new_flow_conditions[flow_index].as_deref(),
                handle.update_condition.as_ref(),
            ) {
                (Some(condition), Some(_)) => {
                    let (signal, subscriptions) =
                        condition_signal_from_expression(condition, &entry.binds)?;
                    Some((signal, subscriptions))
                }
                _ => None,
            }
        } else {
            None
        };
        condition_updates.push(update);
    }
    for (flow_index, ((old_group, new_group), handle)) in old_flow_templates
        .iter()
        .zip(&new_flow_templates)
        .zip(&entry.flow_handles)
        .enumerate()
    {
        for (template_index, new) in new_group.iter().enumerate() {
            *handle.templates[template_index].borrow_mut() = new.clone();
        }
        if let (Some((signal, subscriptions)), Some(update)) = (
            condition_updates[flow_index].take(),
            handle.update_condition.as_ref(),
        ) {
            update(tree, signal, subscriptions);
        }
        for (template_index, (old, new)) in old_group.iter().zip(new_group).enumerate() {
            apply_flow_template_changes(
                tree,
                &handle.template_nodes[template_index],
                old,
                new,
                entry.store.as_ref(),
                &entry.binds,
                &entry.actions,
                &mut report,
                None,
            )?;
        }
    }
    for (flow_index, (old_each, new_each)) in old_flow_iterables
        .iter()
        .zip(&new_flow_iterables)
        .enumerate()
    {
        if old_each == new_each {
            continue;
        }
        let Some(path) = new_each.as_deref() else {
            continue;
        };
        let bind = registered_iterable_bind(path, &entry.binds)?;
        let handle = &entry.flow_handles[flow_index];
        let update = handle.update_each.as_ref().ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "el flujo no puede cambiar su iterable al bind {path}"
            ))
        })?;
        if !update(tree, bind.signal.as_ref()) {
            return Err(HotError::NeedsRebuild(format!(
                "el iterable {path} tiene un tipo distinto al for compilado"
            )));
        }
    }

    for change in &changes.changed_props {
        let (Some(&id), Some(node)) = (keys.get(&change.key), new_nodes.get(change.key.as_str()))
        else {
            continue;
        };
        if let Some(old_node) = find_node_by_key(&entry.ir, &change.key)
            && requires_control_remount(old_node, node, &change.props)
        {
            remount_control_node(
                tree,
                node,
                id,
                &entry.scope,
                entry.store.as_ref(),
                &entry.binds,
                &entry.actions,
                &entry.editor_refs,
                &mut keys,
                &mut buttons,
                &mut editors,
                &mut checkboxes,
                &mut sliders,
            )?;
            report.removed += 1;
            report.added += 1;
            report.changed_props += change.props.len();
            continue;
        }
        apply_editor_event_handlers(
            node,
            &change.props,
            &entry.binds,
            &entry.actions,
            &entry.editors,
        )?;
        if node.kind == Kind::Button {
            if let Some(button) = entry.buttons.get(&change.key) {
                apply_button_node(tree, button, node, &entry.actions);
            } else {
                apply_props(
                    tree,
                    id,
                    node.kind,
                    &change.props,
                    &entry.binds,
                    &entry.actions,
                    &entry.editors,
                    &entry.checkboxes,
                )?;
            }
        } else if node.kind == Kind::Slider {
            if let Some(slider) = entry.sliders.get(&change.key) {
                apply_slider_node(tree, slider, node);
            } else {
                apply_props(
                    tree,
                    id,
                    node.kind,
                    &change.props,
                    &entry.binds,
                    &entry.actions,
                    &entry.editors,
                    &entry.checkboxes,
                )?;
            }
        } else {
            apply_props(
                tree,
                id,
                node.kind,
                &change.props,
                &entry.binds,
                &entry.actions,
                &entry.editors,
                &entry.checkboxes,
            )?;
        }
        apply_common_style(tree, id, node.kind, &node.props);
        if node.kind != Kind::Slider {
            crate::__view::refresh_hot_view_node(entry.store.as_ref(), id, node.kind, &node.props);
        }
        report.changed_props += change.props.len();
    }

    let old_root = keys.get(&entry.ir.key).copied();
    let root_index = old_root_parent
        .zip(old_root)
        .and_then(|(parent, root)| (tree.children(parent).iter()).position(|child| *child == root));
    let mut component_instances = entry.components.clone();
    remove_replaced(
        tree,
        &entry.ir,
        &new_ir,
        &new_nodes,
        &mut keys,
        &component_instances,
        |tree, _, id| unregister_live_subtree(tree, id),
    );
    for (key, editor) in &entry.editors {
        if changes.removed.contains(key)
            || match editor {
                EditorHandle::TextField(handle) => !tree.contains(handle.borrow().id()),
                EditorHandle::TextArea(handle) => !tree.contains(handle.borrow().id()),
            }
        {
            let widget = match editor {
                EditorHandle::TextField(handle) => handle.borrow().id(),
                EditorHandle::TextArea(handle) => handle.borrow().id(),
            };
            unregister_live_editor(tree.id(), widget);
        }
    }
    report.removed = changes.removed.len();
    keys.retain(|key, _| new_nodes.contains_key(key.as_str()));
    buttons.retain(|key, _| {
        new_nodes
            .get(key.as_str())
            .is_some_and(|node| node.kind == Kind::Button)
    });
    editors.retain(|key, _| {
        new_nodes
            .get(key.as_str())
            .is_some_and(|node| matches!(node.kind, Kind::TextField | Kind::TextArea))
    });
    checkboxes.retain(|key, _| {
        new_nodes
            .get(key.as_str())
            .is_some_and(|node| node.kind == Kind::Checkbox)
    });
    sliders.retain(|key, _| {
        new_nodes
            .get(key.as_str())
            .is_some_and(|node| node.kind == Kind::Slider)
    });
    drop(new_nodes);

    for added in &changes.added {
        let parent_id = match &added.parent {
            Some(parent) => keys.get(parent).copied().ok_or_else(|| {
                HotError::NeedsRebuild(format!(
                    "no se encontró el padre {parent:?} del nodo nuevo {:?}",
                    added.node.key
                ))
            })?,
            None => old_root_parent.ok_or_else(|| {
                HotError::NeedsRebuild("no hay padre para la raíz nueva".to_string())
            })?,
        };
        let mut ui = crate::UiContext::new(tree, &entry.scope, parent_id).map_err(|error| {
            HotError::NeedsRebuild(format!(
                "no se pudo abrir el contexto para montar {:?}: {error}",
                added.node.key
            ))
        })?;
        if let Some(store) = entry.store.as_ref() {
            ui.set_context_store(store);
        }
        let mut nested_flow_instances = Vec::new();
        mount_node(
            &mut ui,
            &added.node,
            &entry.binds,
            &entry.actions,
            &entry.editor_refs,
            &std::collections::HashMap::new(),
            &mut 0,
            &std::collections::HashMap::new(),
            &std::collections::HashMap::new(),
            None,
            &mut nested_flow_instances,
            &mut keys,
            &mut buttons,
            &mut editors,
            &mut checkboxes,
            &mut sliders,
            &std::collections::HashMap::new(),
        )?;
        report.added += 1;
    }

    // Una raíz nueva ocupa el sitio de la anterior entre sus hermanos.
    if let (Some(parent), Some(index), Some(&root)) =
        (old_root_parent, root_index, keys.get(&new_ir.key))
        && old_root != Some(root)
    {
        let mut children = tree.children(parent).to_vec();
        children.retain(|child| *child != root);
        children.insert(index.min(children.len()), root);
        tree.set_children(parent, &children);
    }

    reconcile_component_structure(
        tree,
        &entry,
        &new_ir,
        &keys,
        &mut component_instances,
        &mut report,
    )?;
    if let Some(siblings) = siblings {
        let moved =
            (siblings.reordered(&order)).arrange(tree, &new_ir, &keys, &mut component_instances);
        report.reordered = report.reordered.max(moved);
    }
    for component in &mut component_instances {
        let Some((new_name, new_props)) = find_component_decl(&new_ir, &component.key) else {
            continue;
        };
        if new_name != component.name || new_props == component.props {
            continue;
        }
        let (ctor, _) = component_constructor(&component.name).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "no hay constructor compilado para el componente {} ({})",
                component.name, component.key
            ))
        })?;
        if !tree.contains(component.parent) || !tree.contains(component.root) {
            return Err(HotError::NeedsRebuild(format!(
                "la instancia {} ({}) ya no está montada",
                component.name, component.key
            )));
        }
        let (root, new_scope, local_signals) = stage_component_with_props(
            tree,
            component,
            &new_props,
            &entry.scope,
            entry.store.as_ref(),
            ctor,
        )?;
        component.props = new_props;
        component.scope = new_scope;
        component.root = root;
        component.local_signals = local_signals;
        report.removed += 1;
        report.added += 1;
    }

    name_editors(tree.id(), &entry.scope, view_id, &editors);
    let flow_handles = entry.flow_handles;
    if let Some(old) = entry.keys.get(&entry.ir.key).copied()
        && let Some(new) = keys.get(&new_ir.key).copied()
        && old != new
    {
        replace_root(tree.id(), &entry.scope, old, new);
    }
    VIEWS.with(|views| {
        if let Some(entry) = views.borrow_mut().get_mut(view_id).and_then(|entries| {
            entries
                .iter_mut()
                .find(|entry| entry.instance_id == instance_id)
        }) {
            *entry.back_action_slot.borrow_mut() = root_back_action(&new_ir, &entry.actions);
            entry.ir = new_ir;
            entry.keys = keys;
            entry.buttons = buttons;
            entry.editors = editors;
            entry.checkboxes = checkboxes;
            entry.sliders = sliders;
            entry.components = component_instances;
            entry.flow_handles = flow_handles;
        }
    });

    Ok(report)
}

#[cfg(debug_assertions)]
fn reconcile_component_structure(
    tree: &mut WidgetTree,
    entry: &ViewInstance,
    new_ir: &ViewNode,
    keys: &std::collections::HashMap<String, WidgetId>,
    instances: &mut Vec<ComponentInstance>,
    report: &mut ApplyReport,
) -> Result<(), HotError> {
    fn collect(node: &ViewNode, out: &mut Vec<ComponentPlacement>) {
        for child in &node.children {
            match child {
                ViewChild::Component {
                    name, key, props, ..
                } => out.push((key.clone(), name.clone(), node.key.clone(), props.clone())),
                ViewChild::Node(child) => collect(child, out),
                _ => {}
            }
        }
    }
    fn collect_flow_keys(node: &ViewNode, out: &mut std::collections::HashSet<String>) {
        for child in &node.children {
            match child {
                ViewChild::If(flow) => {
                    collect_all_component_keys(&flow.then_node, out);
                    if let Some(other) = &flow.else_node {
                        collect_all_component_keys(other, out);
                    }
                }
                ViewChild::For(flow) => collect_all_component_keys(&flow.body, out),
                ViewChild::Node(child) => collect_flow_keys(child, out),
                ViewChild::Component { .. } => {}
            }
        }
    }
    fn collect_all_component_keys(node: &ViewNode, out: &mut std::collections::HashSet<String>) {
        for child in &node.children {
            match child {
                ViewChild::Component { key, .. } => {
                    out.insert(key.clone());
                }
                ViewChild::Node(child) => collect_all_component_keys(child, out),
                ViewChild::If(flow) => {
                    collect_all_component_keys(&flow.then_node, out);
                    if let Some(other) = &flow.else_node {
                        collect_all_component_keys(other, out);
                    }
                }
                ViewChild::For(flow) => collect_all_component_keys(&flow.body, out),
            }
        }
    }
    let mut declarations = Vec::new();
    collect(new_ir, &mut declarations);
    let mut declared = declarations
        .iter()
        .map(|(key, ..)| key.clone())
        .collect::<std::collections::HashSet<_>>();
    collect_flow_keys(new_ir, &mut declared);
    for old in instances
        .iter()
        .filter(|item| !declared.contains(item.key.as_str()))
    {
        old.scope.clone().dismount(tree);
        report.removed += 1;
    }
    instances.retain(|item| declared.contains(item.key.as_str()));
    for (key, name, parent_key, props) in &declarations {
        if instances.iter().any(|item| item.key == *key) {
            continue;
        }
        let (ctor, validate) = component_constructor(name).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "no hay constructor compilado para el componente nuevo {name} ({key})"
            ))
        })?;
        validate(props).map_err(HotError::NeedsRebuild)?;
        let parent = *keys.get(parent_key).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "no se encontró el padre {parent_key:?} del componente {name} ({key})"
            ))
        })?;
        let scope = entry.scope.child_component(key);
        let mut ui = crate::UiContext::new(tree, &scope, parent).map_err(|error| {
            HotError::NeedsRebuild(format!(
                "no se pudo abrir el scope del componente {name} ({key}): {error}"
            ))
        })?;
        if let Some(store) = entry.store.as_ref() {
            ui.set_context_store(store);
        }
        let (root, local_signals, _) =
            ctor(&mut ui, props, None).map_err(HotError::NeedsRebuild)?;
        let instance = ComponentInstance {
            name: name.clone(),
            key: key.clone(),
            props: props.clone(),
            scope,
            root,
            parent,
            index: 0,
            local_signals,
        };
        track_component(&instance);
        instances.push(instance);
        report.added += 1;
    }
    Ok(())
}

/// Si la edición solo toca propiedades: los mismos hijos en el mismo orden, sin
/// dos bloques que puedan confundirse. Entonces no hay nada que recolocar.
#[cfg(debug_assertions)]
fn same_structure(old: &ViewNode, new: &ViewNode) -> bool {
    fn visit<'a>(
        old: &ViewNode,
        new: &'a ViewNode,
        origins: &mut std::collections::HashSet<&'a str>,
    ) -> bool {
        old.key == new.key
            && old.kind == new.kind
            && old.children.len() == new.children.len()
            && (old.children.iter().zip(&new.children)).all(|pair| match pair {
                (ViewChild::Node(old), ViewChild::Node(new)) => visit(old, new, origins),
                (
                    ViewChild::Component { name, key, .. },
                    ViewChild::Component {
                        name: new_name,
                        key: new_key,
                        ..
                    },
                ) => name == new_name && key == new_key,
                (ViewChild::If(old), ViewChild::If(new)) => {
                    old.cond == new.cond && origins.insert(&new.cond)
                }
                (ViewChild::For(old), ViewChild::For(new)) => {
                    old.each == new.each && origins.insert(&new.each)
                }
                _ => false,
            })
    }
    visit(old, new, &mut std::collections::HashSet::new())
}

/// Hijos de un contenedor de la vista antes de cambiarla.
#[cfg(debug_assertions)]
struct Container {
    children: Vec<WidgetId>,
    /// Los que la vista no declara: los montó la app a mano.
    foreign: std::collections::HashSet<WidgetId>,
}

/// Qué hay en cada contenedor de una vista además de los nodos y componentes que
/// la IR puede nombrar.
#[cfg(debug_assertions)]
struct Siblings {
    containers: std::collections::HashMap<String, Container>,
    /// Widgets de cada `if`/`for`, en el orden de la vista. `None` si no se
    /// reconocen: su contenedor no se puede reordenar.
    flows: Vec<Option<Vec<WidgetId>>>,
}

/// Los widgets de un `for` anidado: el que contiene las filas y su centinela.
#[cfg(debug_assertions)]
fn flow_group(tree: &WidgetTree, widget: WidgetId) -> Vec<WidgetId> {
    use crate::__view::{FlowWidget, flow_widget};
    let sentinel = tree.parent(widget).and_then(|parent| {
        let children = tree.children(parent);
        let index = children.iter().position(|child| *child == widget)?;
        let next = *children.get(index + 1)?;
        (flow_widget(tree.id(), widget).is_none()
            && flow_widget(tree.id(), next) == Some(FlowWidget::ForSentinel))
        .then_some(next)
    });
    std::iter::once(widget).chain(sentinel).collect()
}

#[cfg(debug_assertions)]
impl Siblings {
    fn of_view(tree: &WidgetTree, entry: &ViewInstance) -> Self {
        Self::collect(tree, &entry.ir, &entry.keys, &entry.components)
    }

    fn collect(
        tree: &WidgetTree,
        ir: &ViewNode,
        keys: &std::collections::HashMap<String, WidgetId>,
        components: &[ComponentInstance],
    ) -> Self {
        fn visit(
            tree: &WidgetTree,
            node: &ViewNode,
            keys: &std::collections::HashMap<String, WidgetId>,
            roots: &std::collections::HashMap<&str, WidgetId>,
            out: &mut Siblings,
        ) {
            use crate::__view::{FlowWidget, flow_widget};
            if !node.kind.accepts_children() {
                return;
            }
            let id = keys.get(&node.key).copied().filter(|id| tree.contains(*id));
            let children = id.map(|id| tree.children(id).to_vec()).unwrap_or_default();
            let declared = (node.children.iter())
                .filter_map(|child| match child {
                    ViewChild::Node(child) => keys.get(&child.key).copied(),
                    ViewChild::Component { key, .. } => roots.get(key.as_str()).copied(),
                    ViewChild::If(_) | ViewChild::For(_) => None,
                })
                .collect::<std::collections::HashSet<_>>();
            let mut foreign = std::collections::HashSet::new();
            let mut found = std::collections::VecDeque::new();
            let mut index = 0;
            while let Some(&child) = children.get(index) {
                index += 1;
                if declared.contains(&child) {
                    continue;
                }
                let next = children.get(index).copied();
                if flow_widget(tree.id(), child) == Some(FlowWidget::If) {
                    found.push_back((true, vec![child]));
                } else if let Some(next) = next
                    && flow_widget(tree.id(), next) == Some(FlowWidget::ForSentinel)
                {
                    index += 1;
                    found.push_back((false, vec![child, next]));
                } else {
                    foreign.insert(child);
                }
            }
            let known = (node.children.iter())
                .filter_map(|child| match child {
                    ViewChild::If(_) => Some(true),
                    ViewChild::For(_) => Some(false),
                    _ => None,
                })
                .eq(found.iter().map(|(is_if, _)| *is_if));
            out.containers
                .insert(node.key.clone(), Container { children, foreign });
            for child in &node.children {
                match child {
                    ViewChild::Node(child) => visit(tree, child, keys, roots, out),
                    ViewChild::If(_) | ViewChild::For(_) => {
                        let widgets = found.pop_front().map(|(_, widgets)| widgets);
                        out.flows.push(widgets.filter(|_| known));
                    }
                    ViewChild::Component { .. } => {}
                }
            }
        }
        let roots = (components.iter())
            .map(|component| (component.key.as_str(), component.root))
            .collect();
        let mut out = Self {
            containers: std::collections::HashMap::new(),
            flows: Vec::new(),
        };
        visit(tree, ir, keys, &roots, &mut out);
        out
    }

    /// Los flujos en el orden que dio [`align_flows`].
    fn reordered(mut self, order: &[usize]) -> Self {
        self.flows = (order.iter())
            .map(|index| self.flows.get(*index).cloned().flatten())
            .collect();
        self
    }

    /// Comprueba que se podrá colocar cada hijo antes de tocar nada.
    fn validate(&self, old: &ViewNode, new: &ViewNode) -> Result<(), HotError> {
        fn names(node: &ViewNode) -> Vec<(u8, &str)> {
            (node.children.iter())
                .map(|child| match child {
                    ViewChild::Node(child) => (0, child.key.as_str()),
                    ViewChild::Component { key, .. } => (1, key.as_str()),
                    ViewChild::If(_) => (2, ""),
                    ViewChild::For(_) => (3, ""),
                })
                .collect()
        }
        fn visit(
            siblings: &Siblings,
            old: &std::collections::HashMap<String, &ViewNode>,
            node: &ViewNode,
            flow: &mut usize,
        ) -> Result<(), HotError> {
            let mut known = true;
            for child in &node.children {
                match child {
                    ViewChild::Node(child) => visit(siblings, old, child, flow)?,
                    ViewChild::If(_) | ViewChild::For(_) => {
                        known &= siblings.flows.get(*flow).is_some_and(Option::is_some);
                        *flow += 1;
                    }
                    ViewChild::Component { .. } => {}
                }
            }
            if !known
                && old
                    .get(&node.key)
                    .is_none_or(|old| names(old) != names(node))
            {
                return Err(HotError::NeedsRebuild(format!(
                    "no se reconocen los bloques if/for montados en {:?}: no se puede reordenar",
                    node.key
                )));
            }
            Ok(())
        }
        let mut old_nodes = std::collections::HashMap::new();
        index_nodes(old, &mut old_nodes);
        visit(self, &old_nodes, new, &mut 0)?;
        let replaced = old.key != new.key || old.kind != new.kind;
        if replaced && (self.containers.get(&old.key)).is_some_and(|root| !root.foreign.is_empty())
        {
            return Err(HotError::NeedsRebuild(format!(
                "la raíz {:?} contiene widgets montados fuera de view!; reemplazarla requiere rebuild",
                old.key
            )));
        }
        Ok(())
    }

    /// Deja los hijos de cada contenedor en el orden de la vista nueva. Devuelve
    /// en cuántos cambió el orden de lo que ya estaba.
    ///
    /// Los widgets ajenos siguen detrás del hermano que tenían delante; los que
    /// estaban al final, al final.
    fn arrange(
        &self,
        tree: &mut WidgetTree,
        ir: &ViewNode,
        keys: &std::collections::HashMap<String, WidgetId>,
        components: &mut [ComponentInstance],
    ) -> usize {
        fn visit(
            siblings: &Siblings,
            tree: &mut WidgetTree,
            node: &ViewNode,
            keys: &std::collections::HashMap<String, WidgetId>,
            components: &mut [ComponentInstance],
            flow: &mut usize,
        ) -> usize {
            if !node.kind.accepts_children() {
                return 0;
            }
            let mut moved = 0;
            let parent = keys.get(&node.key).copied();
            let mut expected = Vec::with_capacity(node.children.len());
            let mut known = true;
            for child in &node.children {
                match child {
                    ViewChild::Node(child) => {
                        moved += visit(siblings, tree, child, keys, components, flow);
                        expected.extend(keys.get(&child.key));
                    }
                    ViewChild::Component { key, .. } => {
                        let found = components.iter_mut().find(|item| item.key == *key);
                        if let (Some(item), Some(parent)) = (found, parent) {
                            item.parent = parent;
                            item.index = expected.len();
                            expected.push(item.root);
                        }
                    }
                    ViewChild::If(_) | ViewChild::For(_) => {
                        match siblings.flows.get(*flow) {
                            Some(Some(widgets)) => expected.extend(widgets),
                            _ => known = false,
                        }
                        *flow += 1;
                    }
                }
            }
            let Some(parent) = parent.filter(|parent| known && tree.contains(*parent)) else {
                return moved;
            };
            expected.retain(|widget| tree.contains(*widget));
            if let Some(before) = siblings.containers.get(&node.key) {
                let place = (expected.iter().enumerate())
                    .map(|(index, widget)| (*widget, index))
                    .collect::<std::collections::HashMap<_, _>>();
                let mut order = before.children.iter().filter_map(|child| place.get(child));
                let mut last = order.next();
                moved += usize::from(order.any(|index| {
                    let backwards = last > Some(index);
                    last = Some(index);
                    backwards
                }));
                if !before.foreign.is_empty() {
                    expected = before.with_foreign(tree, &expected);
                }
            }
            if tree.children(parent) != expected {
                tree.set_children(parent, &expected);
            }
            moved
        }
        visit(self, tree, ir, keys, components, &mut 0)
    }
}

#[cfg(debug_assertions)]
impl Container {
    fn with_foreign(&self, tree: &WidgetTree, declared: &[WidgetId]) -> Vec<WidgetId> {
        let placed = declared
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        // El último declarado de antes: lo que había detrás cierra el contenedor.
        let end = (self.children.iter())
            .rposition(|child| !self.foreign.contains(child))
            .map_or(0, |index| index + 1);
        let mut first = Vec::new();
        let mut after = std::collections::HashMap::<WidgetId, Vec<WidgetId>>::new();
        let mut anchor = None;
        for child in &self.children[..end] {
            if placed.contains(child) {
                anchor = Some(*child);
            } else if self.foreign.contains(child) && tree.contains(*child) {
                match anchor {
                    Some(anchor) => after.entry(anchor).or_default().push(*child),
                    None => first.push(*child),
                }
            }
        }
        let mut out = first;
        for child in declared {
            out.push(*child);
            out.extend(after.remove(child).into_iter().flatten());
        }
        out.extend((self.children[end..].iter()).filter(|child| tree.contains(**child)));
        out
    }
}

/// Reordena los `if`/`for` de la vista anterior para que cada uno quede frente
/// al que lo continúa en la nueva: así mover una lista entera la mueve de
/// verdad, con sus filas, en vez de repartir las colecciones entre las listas
/// que había. Devuelve de qué posición viene cada flujo.
#[cfg(debug_assertions)]
fn align_flows(entry: &mut ViewInstance, new: &ViewNode) -> Vec<usize> {
    fn is_flow(child: &ViewChild) -> bool {
        matches!(child, ViewChild::If(_) | ViewChild::For(_))
    }
    /// Mismo flujo con otro cuerpo.
    fn same_source(old: &ViewChild, new: &ViewChild) -> bool {
        match (old, new) {
            (ViewChild::If(old), ViewChild::If(new)) => old.cond == new.cond,
            (ViewChild::For(old), ViewChild::For(new)) => {
                old.each == new.each && old.item == new.item && old.key_expr == new.key_expr
            }
            _ => false,
        }
    }
    fn permutation(old: &[&ViewChild], new: &[&ViewChild]) -> Vec<usize> {
        let mut source = vec![None; new.len()];
        let mut used = vec![false; old.len()];
        let mut pair = |matches: &dyn Fn(usize, usize) -> bool| {
            for (index, source) in source.iter_mut().enumerate() {
                if source.is_none() {
                    // Primero el que ya está enfrente.
                    *source = std::iter::once(index)
                        .chain(0..old.len())
                        .find(|candidate| !used[*candidate] && matches(*candidate, index));
                    if let Some(source) = *source {
                        used[source] = true;
                    }
                }
            }
        };
        pair(&|a, b| old[a] == new[b]);
        pair(&|a, b| same_source(old[a], new[b]));
        pair(&|a, b| {
            matches!(
                (old[a], new[b]),
                (ViewChild::If(_), ViewChild::If(_)) | (ViewChild::For(_), ViewChild::For(_))
            )
        });
        pair(&|_, _| true);
        source.into_iter().flatten().collect()
    }
    fn number(node: &ViewNode, next: &mut usize, out: &mut Vec<(String, Vec<usize>)>) {
        let mut own = Vec::new();
        for child in &node.children {
            match child {
                ViewChild::Node(child) => number(child, next, out),
                child if is_flow(child) => {
                    own.push(*next);
                    *next += 1;
                }
                _ => {}
            }
        }
        if !own.is_empty() {
            out.push((node.key.clone(), own));
        }
    }
    fn permute(
        node: &mut ViewNode,
        new: &std::collections::HashMap<String, &ViewNode>,
        numbers: &mut std::collections::HashMap<String, Vec<usize>>,
        order: &mut Vec<usize>,
    ) {
        if let (Some(numbers), Some(new)) = (numbers.get_mut(&node.key), new.get(&node.key)) {
            let old_flows = node.children.iter().filter(|child| is_flow(child));
            let old_flows = old_flows.collect::<Vec<_>>();
            let new_flows = new.children.iter().filter(|child| is_flow(child));
            let new_flows = new_flows.collect::<Vec<_>>();
            if old_flows.len() == new_flows.len() {
                let source = permutation(&old_flows, &new_flows);
                if source
                    .iter()
                    .enumerate()
                    .any(|(index, source)| index != *source)
                {
                    let mut flows = (source.iter())
                        .map(|index| old_flows[*index].clone())
                        .collect::<Vec<_>>()
                        .into_iter();
                    *numbers = source.iter().map(|index| numbers[*index]).collect();
                    for child in node.children.iter_mut().filter(|child| is_flow(child)) {
                        if let Some(flow) = flows.next() {
                            *child = flow;
                        }
                    }
                }
            }
        }
        let mut own = numbers
            .get(&node.key)
            .cloned()
            .unwrap_or_default()
            .into_iter();
        for child in &mut node.children {
            match child {
                ViewChild::Node(child) => permute(child, new, numbers, order),
                child if is_flow(child) => order.extend(own.next()),
                _ => {}
            }
        }
    }

    let mut numbers = Vec::new();
    number(&entry.ir, &mut 0, &mut numbers);
    let mut new_nodes = std::collections::HashMap::new();
    index_nodes(new, &mut new_nodes);
    let mut order = Vec::new();
    permute(
        &mut entry.ir,
        &new_nodes,
        &mut numbers.into_iter().collect(),
        &mut order,
    );
    if order.len() == entry.flow_handles.len() {
        entry.flow_handles = (order.iter())
            .map(|index| entry.flow_handles[*index].clone())
            .collect();
    }
    order
}

#[cfg(debug_assertions)]
fn mounted_components(
    components: &[ComponentInstance],
) -> std::collections::HashMap<String, WidgetId> {
    (components.iter())
        .map(|component| (component.key.clone(), component.root))
        .collect()
}

/// Quita los nodos que la vista nueva no tiene o cambia de tipo.
///
/// Lo que sigue en la vista con otro contenedor pasa antes a la raíz del árbol,
/// sin dejar de estar montado: no se va con el que desaparece ni pierde el foco,
/// y [`Siblings::arrange`] lo coloca en su sitio nuevo.
#[cfg(debug_assertions)]
fn remove_replaced(
    tree: &mut WidgetTree,
    old: &ViewNode,
    new: &ViewNode,
    new_nodes: &std::collections::HashMap<String, &ViewNode>,
    keys: &mut std::collections::HashMap<String, WidgetId>,
    components: &[ComponentInstance],
    mut forget: impl FnMut(&WidgetTree, &str, WidgetId),
) {
    fn collect(
        node: &ViewNode,
        new_nodes: &std::collections::HashMap<String, &ViewNode>,
        out: &mut Vec<String>,
    ) {
        if (new_nodes.get(&node.key)).is_none_or(|new| new.kind != node.kind) {
            out.push(node.key.clone());
        }
        for child in &node.children {
            if let ViewChild::Node(child) = child {
                collect(child, new_nodes, out);
            }
        }
    }
    fn detach_moved(
        tree: &mut WidgetTree,
        node: &ViewNode,
        kept: &std::collections::HashMap<String, WidgetId>,
        old: &std::collections::HashMap<String, &ViewNode>,
        components: &[ComponentInstance],
    ) {
        let parent = kept.get(&node.key).copied();
        // Una fila formada solo por un componente no tiene contenedor propio.
        let virtual_root =
            parent.is_none() && (old.get(&node.key)).is_some_and(|old| old.kind == node.kind);
        for child in &node.children {
            let widget = match child {
                ViewChild::Node(child) => kept.get(&child.key).copied(),
                ViewChild::Component { key, .. } => (components.iter())
                    .find(|component| component.key == *key)
                    .map(|component| component.root),
                ViewChild::If(_) | ViewChild::For(_) => None,
            };
            if !virtual_root
                && let Some(widget) = widget.filter(|widget| tree.contains(*widget))
                && tree.parent(widget) != parent
                && let Some(root) = tree.root()
            {
                let mut children = tree.children(root).to_vec();
                children.retain(|child| *child != widget);
                children.push(widget);
                tree.set_children(root, &children);
            }
            if let ViewChild::Node(child) = child {
                detach_moved(tree, child, kept, old, components);
            }
        }
    }

    let mut replaced = Vec::new();
    collect(old, new_nodes, &mut replaced);
    let gone = (replaced.iter())
        .filter_map(|key| Some((key.clone(), keys.remove(key)?)))
        .collect::<Vec<_>>();
    let mut old_nodes = std::collections::HashMap::new();
    index_nodes(old, &mut old_nodes);
    detach_moved(tree, new, keys, &old_nodes, components);
    for (key, id) in gone {
        if tree.contains(id) {
            forget(tree, &key, id);
            tree.remove(id);
        }
    }
}

#[cfg(debug_assertions)]
fn validate_expr_compat(
    old: &ViewNode,
    new: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    fn validate_components(old: &ViewNode, new: &ViewNode) -> Result<(), HotError> {
        let old_components = old
            .children
            .iter()
            .filter_map(|child| match child {
                ViewChild::Component {
                    name, key, props, ..
                } => Some((name, key, props)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let new_components = new
            .children
            .iter()
            .filter_map(|child| match child {
                ViewChild::Component {
                    name, key, props, ..
                } => Some((name, key, props)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let old_by_key = old_components
            .iter()
            .map(|item| (item.1.as_str(), item))
            .collect::<std::collections::HashMap<_, _>>();
        for (name, key, after) in &new_components {
            if let Some((old_name, _, _)) = old_by_key.get(key.as_str())
                && *old_name != *name
            {
                return Err(HotError::NeedsRebuild(format!(
                    "cambiar la identidad del componente {key} de {old_name} a {name} requiere rebuild"
                )));
            }
            let before = old_by_key
                .get(key.as_str())
                .filter(|(old_name, _, _)| old_name == name)
                .map(|(_, _, props)| *props);
            let Some(before) = before else {
                let (_, validate) = component_constructor(name).ok_or_else(|| {
                    HotError::NeedsRebuild(format!(
                        "no hay constructor compilado para el componente nuevo {name} ({key})"
                    ))
                })?;
                if let Some((prop, _)) = after
                    .iter()
                    .find(|(_, value)| matches!(value, Value::Expr(_)))
                {
                    return Err(HotError::NeedsRebuild(format!(
                        "el prop {prop:?} del componente nuevo {name} ({key}) usa una expresión Rust"
                    )));
                }
                if !after.iter().all(|(_, value)| is_hot_literal(value)) {
                    return Err(HotError::NeedsRebuild(format!(
                        "los props del componente nuevo {name} ({key}) deben ser literales"
                    )));
                }
                validate(after).map_err(HotError::NeedsRebuild)?;
                continue;
            };
            let mut names = std::collections::HashSet::new();
            names.extend(before.iter().map(|(name, _)| name.as_str()));
            names.extend(after.iter().map(|(name, _)| name.as_str()));
            for prop in names {
                let before_value = before
                    .iter()
                    .find(|(old_prop, _)| old_prop == prop)
                    .map(|(_, value)| value);
                let after_value = after
                    .iter()
                    .find(|(new_prop, _)| new_prop == prop)
                    .map(|(_, value)| value);
                if before_value == after_value {
                    continue;
                }
                let before_is_resolved_compatible = before_value
                    .is_none_or(|value| matches!(value, Value::Expr(_)) || is_hot_literal(value));
                if !before_is_resolved_compatible || !after_value.is_none_or(is_hot_literal) {
                    return Err(HotError::NeedsRebuild(format!(
                        "prop {prop:?} del componente {name} ({key}) no es un literal hot-compatible"
                    )));
                }
            }
            if before != *after {
                let (_, validate) = component_constructor(name).ok_or_else(|| {
                    HotError::NeedsRebuild(format!(
                        "no hay constructor compilado para el componente {name} ({key})"
                    ))
                })?;
                validate(after).map_err(HotError::NeedsRebuild)?;
            }
        }
        for old_child in old.children.iter().filter_map(|child| match child {
            ViewChild::Node(node) => Some(node),
            _ => None,
        }) {
            if let Some(new_child) = new.children.iter().find_map(|child| match child {
                ViewChild::Node(node)
                    if node.key == old_child.key && node.kind == old_child.kind =>
                {
                    Some(node)
                }
                _ => None,
            }) {
                validate_components(old_child, new_child)?;
            }
        }
        Ok(())
    }

    let mut candidate = new.clone();
    resolve_changed_static_expressions(old, &mut candidate, binds)?;
    fn collect_static_components(node: &ViewNode, out: &mut Vec<ComponentDeclaration>) {
        for child in &node.children {
            match child {
                ViewChild::Component {
                    name, key, props, ..
                } => out.push((key.clone(), name.clone(), props.clone())),
                ViewChild::Node(child) => collect_static_components(child, out),
                // Flow instances are validated against the compiled templates
                // above; their dynamic scopes are reconciled by the flow layer.
                ViewChild::If(_) | ViewChild::For(_) => {}
            }
        }
    }
    let mut old_components = Vec::new();
    let mut new_components = Vec::new();
    collect_static_components(old, &mut old_components);
    collect_static_components(&candidate, &mut new_components);
    let old_by_key = old_components
        .iter()
        .map(|(key, name, props)| (key.as_str(), (name, props)))
        .collect::<std::collections::HashMap<_, _>>();
    for (key, name, props) in &new_components {
        if let Some((old_name, _)) = old_by_key.get(key.as_str()) {
            if *old_name != name {
                return Err(HotError::NeedsRebuild(format!(
                    "cambiar la identidad del componente {key} de {old_name} a {name} requiere rebuild"
                )));
            }
            continue;
        }
        let (_, validate) = component_constructor(name).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "no hay constructor compilado para el componente nuevo {name} ({key})"
            ))
        })?;
        if let Some((prop, _)) = props
            .iter()
            .find(|(_, value)| matches!(value, Value::Expr(_)))
        {
            return Err(HotError::NeedsRebuild(format!(
                "el prop {prop:?} del componente nuevo {name} ({key}) usa una expresión Rust"
            )));
        }
        if !props.iter().all(|(_, value)| is_hot_literal(value)) {
            return Err(HotError::NeedsRebuild(format!(
                "los props del componente nuevo {name} ({key}) deben ser literales"
            )));
        }
        validate(props).map_err(HotError::NeedsRebuild)?;
    }
    validate_components(old, &candidate)
}

#[cfg(debug_assertions)]
fn is_hot_literal(value: &Value) -> bool {
    matches!(value, Value::Str(_) | Value::Num(_) | Value::Bool(_))
}

#[cfg(debug_assertions)]
fn resolve_hot_component_props(
    props: &[(String, Value)],
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Option<Vec<(String, Value)>> {
    props
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Value::Expr(source) => evaluate_expression(source, binds).ok()?,
                value => value.clone(),
            };
            is_hot_literal(&value).then(|| (name.clone(), value))
        })
        .collect()
}

#[cfg(debug_assertions)]
fn find_component_decl(node: &ViewNode, key: &str) -> Option<(String, Vec<(String, Value)>)> {
    for child in &node.children {
        match child {
            ViewChild::Component {
                name,
                key: child_key,
                props,
                ..
            } if child_key == key => {
                return Some((name.clone(), props.clone()));
            }
            ViewChild::Node(child) => {
                if let Some(found) = find_component_decl(child, key) {
                    return Some(found);
                }
            }
            ViewChild::If(flow) => {
                if let Some(found) = find_component_decl(&flow.then_node, key) {
                    return Some(found);
                }
                if let Some(found) = flow
                    .else_node
                    .as_ref()
                    .and_then(|other| find_component_decl(other, key))
                {
                    return Some(found);
                }
            }
            ViewChild::For(flow) => {
                if let Some(found) = find_component_decl(&flow.body, key) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(debug_assertions)]
fn index_nodes<'a>(
    node: &'a ViewNode,
    nodes: &mut std::collections::HashMap<String, &'a ViewNode>,
) {
    nodes.insert(node.key.clone(), node);
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            index_nodes(child, nodes);
        }
    }
}

#[cfg(debug_assertions)]
fn find_node_by_key<'a>(node: &'a ViewNode, key: &str) -> Option<&'a ViewNode> {
    if node.key == key {
        return Some(node);
    }
    for child in &node.children {
        let found = match child {
            ViewChild::Node(child) => find_node_by_key(child, key),
            ViewChild::If(flow) => find_node_by_key(&flow.then_node, key).or_else(|| {
                flow.else_node
                    .as_deref()
                    .and_then(|other| find_node_by_key(other, key))
            }),
            ViewChild::For(flow) => find_node_by_key(&flow.body, key),
            ViewChild::Component { .. } => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

#[cfg(debug_assertions)]
fn validate_flow_compat(
    old: &ViewNode,
    new: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    fn visit(
        old: &ViewNode,
        new: &ViewNode,
        binds: &std::collections::HashMap<String, BindSpec>,
    ) -> Result<(), HotError> {
        let old_flows: Vec<&ViewChild> = old
            .children
            .iter()
            .filter(|child| matches!(child, ViewChild::If(_) | ViewChild::For(_)))
            .collect();
        let new_flows: Vec<&ViewChild> = new
            .children
            .iter()
            .filter(|child| matches!(child, ViewChild::If(_) | ViewChild::For(_)))
            .collect();
        if old_flows.len() != new_flows.len() {
            return Err(HotError::NeedsRebuild(
                "agregar o quitar bloques if/for requiere rebuild".into(),
            ));
        }
        for (old_flow, new_flow) in old_flows.into_iter().zip(new_flows) {
            match (old_flow, new_flow) {
                (ViewChild::If(old), ViewChild::If(new)) => {
                    if old.cond != new.cond {
                        match evaluate_expression(&new.cond, binds)? {
                            Value::Bool(_) => {}
                            _ => {
                                return Err(HotError::NeedsRebuild(format!(
                                    "expresión fuera del subconjunto: condición {:?} no produce bool",
                                    new.cond
                                )));
                            }
                        }
                    }
                    validate_template_shape(&old.then_node, &new.then_node)?;
                    match (&old.else_node, &new.else_node) {
                        (Some(old), Some(new)) => validate_template_shape(old, new)?,
                        (None, None) => {}
                        _ => {
                            return Err(HotError::NeedsRebuild(
                                "cambió la estructura else del bloque if".into(),
                            ));
                        }
                    }
                }
                (ViewChild::For(old), ViewChild::For(new)) => {
                    if old.item != new.item || old.key_expr != new.key_expr {
                        return Err(HotError::NeedsRebuild(
                            "cambió item o key del bloque for; su función key está compilada"
                                .into(),
                        ));
                    }
                    validate_template_shape(&old.body, &new.body)?;
                }
                _ => {
                    return Err(HotError::NeedsRebuild(
                        "se cambió el tipo u orden de los bloques if/for".into(),
                    ));
                }
            }
        }
        for old_child in &old.children {
            let ViewChild::Node(old_child) = old_child else {
                continue;
            };
            if let Some(new_child) = new.children.iter().find_map(|child| match child {
                ViewChild::Node(new_child)
                    if new_child.key == old_child.key && new_child.kind == old_child.kind =>
                {
                    Some(new_child)
                }
                _ => None,
            }) {
                visit(old_child, new_child, binds)?;
            }
        }
        Ok(())
    }
    visit(old, new, binds)
}

#[cfg(debug_assertions)]
fn validate_flow_locations(old: &ViewNode, new: &ViewNode) -> Result<(), HotError> {
    fn collect(node: &ViewNode, path: &mut Vec<String>, out: &mut Vec<String>) {
        let mut flow_ordinal = 0;
        for child in &node.children {
            match child {
                ViewChild::Node(child) => {
                    path.push(format!("node:{}:{:?}", child.key, child.kind));
                    collect(child, path, out);
                    path.pop();
                }
                ViewChild::If(flow) => {
                    let flow_path = format!("{}#flow{flow_ordinal}", path.join("/"));
                    flow_ordinal += 1;
                    out.push(format!("{flow_path}:if"));
                    path.push(format!("{flow_path}/then"));
                    collect(&flow.then_node, path, out);
                    path.pop();
                    if let Some(other) = &flow.else_node {
                        path.push(format!("{flow_path}/else"));
                        collect(other, path, out);
                        path.pop();
                    }
                }
                ViewChild::For(flow) => {
                    let flow_path = format!("{}#flow{flow_ordinal}", path.join("/"));
                    flow_ordinal += 1;
                    out.push(format!("{flow_path}:for"));
                    path.push(format!("{flow_path}/body"));
                    collect(&flow.body, path, out);
                    path.pop();
                }
                ViewChild::Component { .. } => {}
            }
        }
    }

    let mut old_locations = Vec::new();
    let mut new_locations = Vec::new();
    collect(
        old,
        &mut vec![format!("{}:{:?}", old.key, old.kind)],
        &mut old_locations,
    );
    collect(
        new,
        &mut vec![format!("{}:{:?}", new.key, new.kind)],
        &mut new_locations,
    );
    if old_locations != new_locations {
        return Err(HotError::NeedsRebuild(
            "se agregó, quitó o movió un bloque if/for; requiere rebuild".into(),
        ));
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_template_shape(old: &ViewNode, new: &ViewNode) -> Result<(), HotError> {
    // La estructura de los nodos ordinarios puede cambiar: el runtime flujo
    // reemplazará la instancia desde la IR. Se siguen fijando las declaraciones
    // de flujos anidados, que requieren su propio handle.
    if !template_shape_eq(old, new) {
        return Ok(());
    }
    for (old_child, new_child) in old.children.iter().zip(&new.children) {
        match (old_child, new_child) {
            (ViewChild::Node(old), ViewChild::Node(new)) => validate_template_shape(old, new)?,
            (ViewChild::If(old), ViewChild::If(new)) if old.cond == new.cond => {
                validate_template_shape(&old.then_node, &new.then_node)?;
                match (&old.else_node, &new.else_node) {
                    (Some(old), Some(new)) => validate_template_shape(old, new)?,
                    (None, None) => {}
                    _ => {
                        return Err(HotError::NeedsRebuild(
                            "cambió la estructura else dentro de if/for".into(),
                        ));
                    }
                }
            }
            (ViewChild::For(old), ViewChild::For(new))
                if old.item == new.item && old.each == new.each && old.key_expr == new.key_expr =>
            {
                validate_template_shape(&old.body, &new.body)?;
            }
            (
                ViewChild::Component {
                    name: old_name,
                    key: old_key,
                    props: old_props,
                    ..
                },
                ViewChild::Component {
                    name: new_name,
                    key: new_key,
                    ..
                },
            ) if old_name == new_name && old_key == new_key => {
                let _ = old_props;
            }
            _ => {
                return Err(HotError::NeedsRebuild(
                    "cambió el bloque de flujo dentro de if/for".into(),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn template_shape_eq(a: &ViewNode, b: &ViewNode) -> bool {
    a.kind == b.kind
        && a.key == b.key
        && a.children.len() == b.children.len()
        && a.children
            .iter()
            .zip(&b.children)
            .all(|(a, b)| match (a, b) {
                (ViewChild::Node(a), ViewChild::Node(b)) => template_shape_eq(a, b),
                (ViewChild::If(a), ViewChild::If(b)) => {
                    a.cond == b.cond
                        && template_shape_eq(&a.then_node, &b.then_node)
                        && match (&a.else_node, &b.else_node) {
                            (Some(a), Some(b)) => template_shape_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        }
                }
                (ViewChild::For(a), ViewChild::For(b)) => {
                    a.item == b.item
                        && a.each == b.each
                        && a.key_expr == b.key_expr
                        && template_shape_eq(&a.body, &b.body)
                }
                (
                    ViewChild::Component {
                        name: a_name,
                        key: a_key,
                        ..
                    },
                    ViewChild::Component {
                        name: b_name,
                        key: b_key,
                        ..
                    },
                ) => a_name == b_name && a_key == b_key,
                _ => false,
            })
}

#[cfg(debug_assertions)]
fn flow_template_groups(node: &ViewNode, out: &mut Vec<Vec<ViewNode>>) {
    for child in &node.children {
        match child {
            ViewChild::Node(node) => flow_template_groups(node, out),
            ViewChild::For(flow) => {
                out.push(vec![*flow.body.clone()]);
            }
            ViewChild::If(flow) => {
                let mut templates = vec![*flow.then_node.clone()];
                if let Some(node) = &flow.else_node {
                    templates.push(*node.clone());
                }
                out.push(templates);
            }
            ViewChild::Component { .. } => {}
        }
    }
}

#[cfg(debug_assertions)]
fn flow_conditions(node: &ViewNode, out: &mut Vec<Option<String>>) {
    for child in &node.children {
        match child {
            ViewChild::Node(node) => flow_conditions(node, out),
            ViewChild::If(flow) => out.push(Some(flow.cond.clone())),
            ViewChild::For(_) => out.push(None),
            ViewChild::Component { .. } => {}
        }
    }
}

#[cfg(debug_assertions)]
fn flow_iterables(node: &ViewNode, out: &mut Vec<Option<String>>) {
    for child in &node.children {
        match child {
            ViewChild::Node(node) => flow_iterables(node, out),
            ViewChild::If(_) => out.push(None),
            ViewChild::For(flow) => out.push(Some(flow.each.clone())),
            ViewChild::Component { .. } => {}
        }
    }
}

#[cfg(debug_assertions)]
fn flow_paths(node: &ViewNode, out: &mut Vec<(u8, String)>) {
    for (_, value) in &node.props {
        match value {
            Value::Bind(path) => out.push((0, path.clone())),
            Value::Action(path) => out.push((1, path.clone())),
            Value::EditorRef(path) => out.push((2, path.clone())),
            _ => {}
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => flow_paths(child, out),
            ViewChild::If(flow) => {
                flow_paths(&flow.then_node, out);
                if let Some(node) = &flow.else_node {
                    flow_paths(node, out);
                }
            }
            ViewChild::For(flow) => {
                out.push((0, flow.each.clone()));
                flow_paths(&flow.body, out);
            }
            ViewChild::Component { .. } => {}
        }
    }
}

#[cfg(debug_assertions)]
fn validate_registered_flow_paths(
    node: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    compiled: &std::collections::HashSet<&'static str>,
) -> Result<(), HotError> {
    let mut paths = Vec::new();
    flow_paths(node, &mut paths);
    for (kind, path) in paths {
        let registered = match kind {
            0 => binds.contains_key(&path),
            1 => actions.contains_key(&path),
            // Las rutas de editor_ref son literales del programa. El resolver
            // tipado se valida cuando existe una rama o fila montada.
            2 => compiled.contains(path.as_str()),
            _ => false,
        };
        if !compiled.contains(path.as_str()) && !registered {
            let kind = match kind {
                0 => "bind",
                1 => "action",
                _ => "editor_ref",
            };
            return Err(HotError::NeedsRebuild(format!(
                "{kind} {path} no compilado"
            )));
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments)]
fn validate_flow_template_runtime(
    tree: &WidgetTree,
    registry: &FlowNodeRegistry,
    old: &ViewNode,
    new: &ViewNode,
    inherited_binds: &std::collections::HashMap<String, BindSpec>,
    inherited_actions: &std::collections::HashMap<String, ActionFn>,
    inherited_editor_refs: &std::collections::HashMap<String, crate::focus::EditorRef>,
    compiled: &std::collections::HashSet<&'static str>,
) -> Result<(), HotError> {
    let snapshots = registry.snapshots();
    if snapshots.is_empty() {
        validate_nodes(new)?;
        validate_nested_flow_contract(old, new, inherited_binds)?;
        let mut candidate = new.clone();
        resolve_changed_static_expressions(old, &mut candidate, inherited_binds)?;
        validate_uninstantiated_flow_bind_changes(old, &candidate, inherited_binds)?;
        validate_flow_component_declarations(old, &candidate)?;
        validate_registered_flow_paths(&candidate, inherited_binds, inherited_actions, compiled)?;
        return Ok(());
    }

    for snapshot in snapshots {
        if snapshot.scope.disposed() {
            return Err(HotError::NeedsRebuild(
                "el scope de una instancia de flujo está desmontado".into(),
            ));
        }
        for (key, id) in &snapshot.keys {
            if !tree.contains(*id) {
                return Err(HotError::NeedsRebuild(format!(
                    "el nodo {key:?} de una instancia de flujo ya no vive"
                )));
            }
        }
        let binds = merge_flow_binds(inherited_binds, &snapshot.binds);
        let actions = merge_flow_actions(inherited_actions, &snapshot.actions);
        let editor_refs = merge_flow_editor_refs(inherited_editor_refs, &snapshot.editor_refs);
        validate_nested_flow_contract(old, new, &binds)?;
        validate_nodes(new)?;
        validate_refs(new, &binds, &actions, &editor_refs)?;
        let mut candidate = new.clone();
        resolve_changed_static_expressions(old, &mut candidate, &binds)?;
        validate_binding_mounts(&candidate, &binds)?;
        validate_changed_runtime_handles(
            tree,
            old,
            &candidate,
            &snapshot.keys,
            &snapshot.buttons,
            &snapshot.editors,
            &snapshot.checkboxes,
            &snapshot.sliders,
        )?;
        validate_flow_component_declarations(old, &candidate)?;
        validate_registered_flow_paths(&candidate, &binds, &actions, compiled)?;
        validate_nested_flow_runtime(
            tree,
            &snapshot,
            old,
            &candidate,
            &binds,
            &actions,
            &editor_refs,
        )?;
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_nested_flow_runtime(
    tree: &WidgetTree,
    snapshot: &FlowNodeSnapshot,
    old: &ViewNode,
    new: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    editor_refs: &std::collections::HashMap<String, crate::focus::EditorRef>,
) -> Result<(), HotError> {
    let old_sites = nested_flow_sites(old);
    let new_sites = nested_flow_sites(new);
    if old_sites.len() != new_sites.len() || old_sites.len() != snapshot.nested_flows.len() {
        return Err(HotError::NeedsRebuild(
            "cambió la cantidad de flujos anidados compilados".into(),
        ));
    }
    for (flow, ((old_path, old_condition, old_templates), (path, condition, templates))) in snapshot
        .nested_flows
        .iter()
        .zip(old_sites.into_iter().zip(new_sites))
    {
        if !tree.contains(flow.widget)
            || flow.path != path
            || old_path != path
            || old_templates.len() != templates.len()
            || templates.len() != flow.handle.templates.len()
            || templates.len() != flow.handle.template_nodes.len()
        {
            return Err(HotError::NeedsRebuild(
                "cambió la ubicación o las ramas de un flujo anidado".into(),
            ));
        }
        if old_condition != condition {
            let Some(condition) = condition.as_deref() else {
                return Err(HotError::NeedsRebuild(
                    "cambió el tipo de condición de un flujo anidado".into(),
                ));
            };
            if flow.handle.update_condition.is_none() {
                return Err(HotError::NeedsRebuild(
                    "el flujo anidado no puede sustituir su condición".into(),
                ));
            }
            let (_, subscriptions) = condition_signal_from_expression(condition, binds)?;
            for mut subscription in subscriptions {
                subscription.cancel();
            }
        }
        for (index, (before, after)) in old_templates.iter().zip(&templates).enumerate() {
            validate_flow_template_runtime(
                tree,
                &flow.handle.template_nodes[index],
                before,
                after,
                binds,
                actions,
                editor_refs,
                &flow.handle.paths,
            )?;
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_flow_handle_paths(
    tree: &WidgetTree,
    entry: &ViewInstance,
    new_ir: &ViewNode,
) -> Result<(), HotError> {
    let mut templates = Vec::new();
    flow_template_groups(new_ir, &mut templates);
    if templates.len() != entry.flow_handles.len() {
        return Err(HotError::NeedsRebuild(
            "cambió la cantidad de flujos dinámicos compilados".into(),
        ));
    }
    let mut previous = Vec::new();
    flow_template_groups(&entry.ir, &mut previous);
    let mut old_iterables = Vec::new();
    let mut new_iterables = Vec::new();
    flow_iterables(&entry.ir, &mut old_iterables);
    flow_iterables(new_ir, &mut new_iterables);
    for ((old_group, new_group), handle) in previous.iter().zip(&templates).zip(&entry.flow_handles)
    {
        if old_group.len() != new_group.len()
            || old_group.len() != handle.templates.len()
            || old_group.len() != handle.template_nodes.len()
        {
            return Err(HotError::NeedsRebuild(
                "cambió la estructura de ramas del flujo".into(),
            ));
        }
        for (template_index, (old, new)) in old_group.iter().zip(new_group).enumerate() {
            validate_flow_template_runtime(
                tree,
                &handle.template_nodes[template_index],
                old,
                new,
                &entry.binds,
                &entry.actions,
                &entry.editor_refs,
                &handle.paths,
            )?;
            if template_shape_eq(old, new) {
                validate_nested_flow_edits(old, new)?;
            }
        }
    }
    for (index, (old_each, new_each)) in old_iterables.iter().zip(&new_iterables).enumerate() {
        if old_each == new_each {
            continue;
        }
        let Some(path) = new_each else {
            return Err(HotError::NeedsRebuild(
                "cambiar el tipo de flujo al actualizar el iterable requiere rebuild".into(),
            ));
        };
        let bind = registered_iterable_bind(path, &entry.binds)?;
        let Some(handle) = entry.flow_handles.get(index) else {
            return Err(HotError::NeedsRebuild(
                "falta handle compilado para cambiar el iterable del for".into(),
            ));
        };
        if !handle
            .can_update_each
            .as_ref()
            .is_some_and(|supports| supports(bind.signal.as_ref()))
        {
            return Err(HotError::NeedsRebuild(format!(
                "el iterable {path} tiene un tipo distinto al for compilado"
            )));
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn merge_flow_binds(
    inherited: &std::collections::HashMap<String, BindSpec>,
    local: &std::collections::HashMap<String, BindSpec>,
) -> std::collections::HashMap<String, BindSpec> {
    let mut merged = inherited.clone();
    merged.extend(
        local
            .iter()
            .map(|(name, bind)| (name.clone(), bind.clone())),
    );
    merged
}

#[cfg(debug_assertions)]
fn merge_flow_actions(
    inherited: &std::collections::HashMap<String, ActionFn>,
    local: &std::collections::HashMap<String, ActionFn>,
) -> std::collections::HashMap<String, ActionFn> {
    let mut merged = inherited.clone();
    merged.extend(
        local
            .iter()
            .map(|(name, action)| (name.clone(), action.clone())),
    );
    merged
}

#[cfg(debug_assertions)]
fn merge_flow_editor_refs(
    inherited: &std::collections::HashMap<String, crate::focus::EditorRef>,
    local: &std::collections::HashMap<String, crate::focus::EditorRef>,
) -> std::collections::HashMap<String, crate::focus::EditorRef> {
    let mut merged = inherited.clone();
    merged.extend(
        local
            .iter()
            .map(|(name, reference)| (name.clone(), reference.clone())),
    );
    merged
}

#[cfg(debug_assertions)]
fn validate_nested_flow_contract(
    old: &ViewNode,
    new: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    #[derive(PartialEq, Eq)]
    enum Contract {
        If {
            condition: String,
            has_else: bool,
        },
        For {
            item: String,
            each: String,
            key: String,
        },
    }
    fn collect(node: &ViewNode, flows: &mut Vec<Contract>) {
        for child in &node.children {
            match child {
                ViewChild::Node(node) => collect(node, flows),
                ViewChild::If(flow) => {
                    flows.push(Contract::If {
                        condition: flow.cond.clone(),
                        has_else: flow.else_node.is_some(),
                    });
                    collect(&flow.then_node, flows);
                    if let Some(node) = &flow.else_node {
                        collect(node, flows);
                    }
                }
                ViewChild::For(flow) => {
                    flows.push(Contract::For {
                        item: flow.item.clone(),
                        each: flow.each.clone(),
                        key: flow.key_expr.clone(),
                    });
                    collect(&flow.body, flows);
                }
                ViewChild::Component { .. } => {}
            }
        }
    }
    let mut old_flows = Vec::new();
    let mut new_flows = Vec::new();
    collect(old, &mut old_flows);
    collect(new, &mut new_flows);
    if old_flows.len() != new_flows.len() {
        return Err(HotError::NeedsRebuild(
            "cambió la cantidad o el tipo de flujos anidados".into(),
        ));
    }
    for (before, after) in old_flows.into_iter().zip(new_flows) {
        match (before, after) {
            (
                Contract::If {
                    condition: old_condition,
                    has_else: old_else,
                },
                Contract::If {
                    condition: new_condition,
                    has_else: new_else,
                },
            ) => {
                if old_else != new_else {
                    return Err(HotError::NeedsRebuild(
                        "cambió la estructura else dentro de if/for".into(),
                    ));
                }
                if old_condition != new_condition
                    && !matches!(evaluate_expression(&new_condition, binds)?, Value::Bool(_))
                {
                    return Err(HotError::NeedsRebuild(format!(
                        "expresión fuera del subconjunto: condición {new_condition:?} no produce bool"
                    )));
                }
            }
            (
                Contract::For {
                    item: old_item,
                    each: old_each,
                    key: old_key,
                },
                Contract::For {
                    item: new_item,
                    each: new_each,
                    key: new_key,
                },
            ) if old_item == new_item && old_each == new_each && old_key == new_key => {}
            (Contract::For { .. }, Contract::For { .. }) => {
                return Err(HotError::NeedsRebuild(
                    "cambió item, iterable o key de un flujo anidado for".into(),
                ));
            }
            _ => {
                return Err(HotError::NeedsRebuild(
                    "se cambió el tipo u orden de los flujos anidados".into(),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_nested_flow_edits(old: &ViewNode, new: &ViewNode) -> Result<(), HotError> {
    let _ = (old, new);
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_flow_component_declarations(old: &ViewNode, new: &ViewNode) -> Result<(), HotError> {
    type ComponentDeclaration = (String, String, Vec<(String, Value)>);
    fn collect(node: &ViewNode, out: &mut Vec<ComponentDeclaration>) {
        for child in &node.children {
            match child {
                ViewChild::Node(node) => collect(node, out),
                ViewChild::Component {
                    name, key, props, ..
                } => out.push((key.clone(), name.clone(), props.clone())),
                ViewChild::If(_) | ViewChild::For(_) => {}
            }
        }
    }
    let mut old_components = Vec::new();
    let mut new_components = Vec::new();
    collect(old, &mut old_components);
    collect(new, &mut new_components);
    let previous = old_components
        .iter()
        .map(|(key, name, props)| (key.as_str(), (name, props)))
        .collect::<std::collections::HashMap<_, _>>();
    for (key, name, props) in &new_components {
        let Some((old_name, old_props)) = previous.get(key.as_str()) else {
            let (_, validate) = component_constructor(name).ok_or_else(|| {
                HotError::NeedsRebuild(format!(
                    "no hay constructor compilado para el componente nuevo {name} ({key})"
                ))
            })?;
            if !props.iter().all(|(_, value)| is_hot_literal(value)) {
                return Err(HotError::NeedsRebuild(format!(
                    "los props del componente nuevo {name} ({key}) deben ser literales"
                )));
            }
            validate(props).map_err(HotError::NeedsRebuild)?;
            continue;
        };
        if *old_name != name {
            return Err(HotError::NeedsRebuild(format!(
                "cambiar la identidad del componente {key} de {old_name} a {name} requiere rebuild"
            )));
        }
        let mut changed = Vec::new();
        for (prop, value) in props {
            let before = old_props
                .iter()
                .find_map(|(old_prop, value)| (old_prop == prop).then_some(value));
            if before != Some(value) {
                if !is_hot_literal(value) {
                    return Err(HotError::NeedsRebuild(format!(
                        "prop {prop:?} del componente {name} ({key}) no es un literal hot-compatible"
                    )));
                }
                changed.push((prop.clone(), value.clone()));
            }
        }
        if !changed.is_empty() {
            let (_, validate) = component_constructor(name).ok_or_else(|| {
                HotError::NeedsRebuild(format!(
                    "no hay constructor compilado para el componente {name} ({key})"
                ))
            })?;
            validate(&changed).map_err(HotError::NeedsRebuild)?;
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn find_static_template_node<'a>(root: &'a ViewNode, key: &str) -> Option<&'a ViewNode> {
    if root.key == key {
        return Some(root);
    }
    for child in &root.children {
        if let ViewChild::Node(child) = child
            && let Some(found) = find_static_template_node(child, key)
        {
            return Some(found);
        }
    }
    None
}

#[cfg(debug_assertions)]
fn nested_flow_sites(node: &ViewNode) -> Vec<(String, Option<String>, Vec<ViewNode>)> {
    fn collect(
        node: &ViewNode,
        next: &mut usize,
        out: &mut Vec<(String, Option<String>, Vec<ViewNode>)>,
    ) {
        for child in &node.children {
            match child {
                ViewChild::Node(node) => collect(node, next, out),
                ViewChild::If(flow) => {
                    let path = next.to_string();
                    *next += 1;
                    let mut templates = vec![*flow.then_node.clone()];
                    if let Some(other) = &flow.else_node {
                        templates.push(*other.clone());
                    }
                    out.push((path, Some(flow.cond.clone()), templates));
                }
                ViewChild::For(flow) => {
                    let path = next.to_string();
                    *next += 1;
                    out.push((path, None, vec![*flow.body.clone()]));
                }
                ViewChild::Component { .. } => {}
            }
        }
    }

    let mut out = Vec::new();
    collect(node, &mut 0, &mut out);
    out
}

#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments)]
fn apply_nested_flow_template_changes(
    tree: &mut WidgetTree,
    snapshot: &mut FlowNodeSnapshot,
    old: &ViewNode,
    new: &ViewNode,
    store: Option<&ContextStore>,
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    report: &mut ApplyReport,
) -> Result<(), HotError> {
    let sites = nested_flow_sites(new);
    if sites.len() != snapshot.nested_flows.len() {
        return Err(HotError::NeedsRebuild(
            "cambió la cantidad de flujos anidados compilados".into(),
        ));
    }
    let old_sites = nested_flow_sites(old);
    for (flow, ((old_path, old_condition, old_templates), (path, condition, templates))) in snapshot
        .nested_flows
        .iter_mut()
        .zip(old_sites.into_iter().zip(sites))
    {
        if flow.path != path || old_path != path || templates.len() != flow.handle.templates.len() {
            return Err(HotError::NeedsRebuild(
                "cambió la ubicación o las ramas de un flujo anidado".into(),
            ));
        }
        let previous_templates = old_templates;
        for (slot, template) in flow.handle.templates.iter().zip(&templates) {
            *slot.borrow_mut() = template.clone();
        }
        if old_condition != condition
            && let (Some(condition), Some(update)) =
                (condition.as_deref(), flow.handle.update_condition.as_ref())
        {
            let (signal, subscriptions) = condition_signal_from_expression(condition, binds)?;
            update(tree, signal, subscriptions);
        }
        for (index, (before, after)) in previous_templates.iter().zip(&templates).enumerate() {
            apply_flow_template_changes(
                tree,
                &flow.handle.template_nodes[index],
                before,
                after,
                store,
                binds,
                actions,
                report,
                None,
            )?;
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn collect_flow_components(node: &ViewNode, out: &mut Vec<FlowComponentDeclaration>) {
    for child in &node.children {
        match child {
            ViewChild::Node(node) => collect_flow_components(node, out),
            ViewChild::Component {
                name, key, props, ..
            } => out.push((node.key.clone(), name.clone(), key.clone(), props.clone())),
            ViewChild::If(_) | ViewChild::For(_) => {}
        }
    }
}

#[cfg(debug_assertions)]
type FlowComponentDeclaration = (String, String, String, Vec<(String, Value)>);

#[cfg(debug_assertions)]
fn reconcile_flow_components(
    tree: &mut WidgetTree,
    snapshot: &mut FlowNodeSnapshot,
    new: &ViewNode,
    store: Option<&ContextStore>,
    report: &mut ApplyReport,
) -> Result<(), HotError> {
    let mut declarations = Vec::new();
    collect_flow_components(new, &mut declarations);
    let declared = declarations
        .iter()
        .map(|(_, _, key, _)| key.as_str())
        .collect::<std::collections::HashSet<_>>();
    for component in snapshot
        .components
        .iter()
        .filter(|component| !declared.contains(component.key.as_str()))
    {
        component.scope.clone().dismount(tree);
        report.removed += 1;
    }
    snapshot
        .components
        .retain(|component| declared.contains(component.key.as_str()));

    for (parent_key, name, key, props) in declarations {
        if let Some(existing) = snapshot
            .components
            .iter_mut()
            .find(|component| component.key == key)
        {
            if existing.name != name {
                return Err(HotError::NeedsRebuild(format!(
                    "cambiar la identidad del componente {key} de {} a {name} requiere rebuild",
                    existing.name
                )));
            }
            if existing.props == props {
                continue;
            }
            if !props.iter().all(|(_, value)| is_hot_literal(value)) {
                return Err(HotError::NeedsRebuild(format!(
                    "los props del componente {name} ({key}) deben ser literales"
                )));
            }
            let (constructor, validate) = component_constructor(&name).ok_or_else(|| {
                HotError::NeedsRebuild(format!(
                    "no hay constructor compilado para el componente {name} ({key})"
                ))
            })?;
            validate(&props).map_err(HotError::NeedsRebuild)?;
            if !tree.contains(existing.parent) || !tree.contains(existing.root) {
                return Err(HotError::NeedsRebuild(format!(
                    "la instancia del componente {name} ({key}) ya no está montada"
                )));
            }
            let (root, scope, local_signals) = stage_component_with_props(
                tree,
                existing,
                &props,
                &snapshot.scope,
                store,
                constructor,
            )?;
            existing.props = props;
            existing.scope = scope;
            existing.root = root;
            existing.local_signals = local_signals;
            report.removed += 1;
            report.added += 1;
            continue;
        }
        let parent = *snapshot.keys.get(&parent_key).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "no se encontró el padre {parent_key:?} del componente {name} ({key})"
            ))
        })?;
        let (constructor, validate) = component_constructor(&name).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "no hay constructor compilado para el componente nuevo {name} ({key})"
            ))
        })?;
        validate(&props).map_err(HotError::NeedsRebuild)?;
        let scope = snapshot.scope.child_component(&key);
        let mut ui = crate::UiContext::new(tree, &scope, parent).map_err(|error| {
            HotError::NeedsRebuild(format!(
                "no se pudo abrir el scope del componente {name} ({key}): {error}"
            ))
        })?;
        if let Some(store) = store {
            ui.set_context_store(store);
        }
        let (root, local_signals, _) =
            constructor(&mut ui, &props, None).map_err(HotError::NeedsRebuild)?;
        let index = tree
            .children(parent)
            .iter()
            .position(|child| *child == root)
            .unwrap_or(0);
        let instance = ComponentInstance {
            name,
            key,
            props,
            scope,
            root,
            parent,
            index,
            local_signals,
        };
        track_component(&instance);
        snapshot.components.push(instance);
        report.added += 1;
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments)]
fn apply_flow_template_changes(
    tree: &mut WidgetTree,
    registry: &FlowNodeRegistry,
    old: &ViewNode,
    new: &ViewNode,
    store: Option<&ContextStore>,
    inherited_binds: &std::collections::HashMap<String, BindSpec>,
    inherited_actions: &std::collections::HashMap<String, ActionFn>,
    report: &mut ApplyReport,
    only_owner: Option<u64>,
) -> Result<(), HotError> {
    let snapshots = registry.snapshot_entries();
    for (owner_id, mut snapshot) in snapshots {
        if only_owner.is_some_and(|only_owner| only_owner != owner_id) {
            continue;
        }
        let binds = merge_flow_binds(inherited_binds, &snapshot.binds);
        let actions = merge_flow_actions(inherited_actions, &snapshot.actions);
        let old_resolved = snapshot
            .resolved_template
            .clone()
            .unwrap_or_else(|| old.clone());
        let mut resolved_new = new.clone();
        resolve_changed_static_expressions(old, &mut resolved_new, &binds)?;
        resolve_flow_expression_values(&mut resolved_new, Some(&old_resolved), &binds);
        apply_nested_flow_template_changes(
            tree,
            &mut snapshot,
            old,
            &resolved_new,
            store,
            &binds,
            &actions,
            report,
        )?;
        let changes = diff(&old_resolved, &resolved_new);
        let mut new_nodes = std::collections::HashMap::new();
        index_nodes(&resolved_new, &mut new_nodes);
        let siblings = (!same_structure(&old_resolved, &resolved_new))
            .then(|| Siblings::collect(tree, &old_resolved, &snapshot.keys, &snapshot.components));
        let old_root_parent = snapshot
            .keys
            .get(&old_resolved.key)
            .and_then(|id| tree.parent(*id))
            .or(snapshot.row_parent)
            .filter(|parent| tree.contains(*parent));
        for change in &changes.changed_props {
            let (Some(&id), Some(node)) = (
                snapshot.keys.get(&change.key),
                new_nodes.get(change.key.as_str()),
            ) else {
                continue;
            };
            if !tree.contains(id) {
                continue;
            }
            if let Some(old_node) = find_node_by_key(&old_resolved, &change.key)
                && requires_control_remount(old_node, node, &change.props)
            {
                unregister_dynamic_node(
                    snapshot.view_id,
                    snapshot.instance_id,
                    &change.key,
                    tree.id(),
                    id,
                );
                let (new_id, _) = remount_control_node(
                    tree,
                    node,
                    id,
                    &snapshot.scope,
                    store,
                    &binds,
                    &actions,
                    &snapshot.editor_refs,
                    &mut snapshot.keys,
                    &mut snapshot.buttons,
                    &mut snapshot.editors,
                    &mut snapshot.checkboxes,
                    &mut snapshot.sliders,
                )?;
                register_dynamic_node(
                    snapshot.view_id,
                    snapshot.instance_id,
                    &change.key,
                    tree,
                    tree.id(),
                    new_id,
                    &snapshot.scope,
                );
                report.removed += 1;
                report.added += 1;
                report.changed_props += change.props.len();
                continue;
            }
            apply_editor_event_handlers(node, &change.props, &binds, &actions, &snapshot.editors)?;
            if node.kind == Kind::Button {
                if let Some(button) = snapshot.buttons.get(&change.key) {
                    apply_button_node(tree, button, node, &actions);
                } else {
                    apply_props(
                        tree,
                        id,
                        node.kind,
                        &change.props,
                        &binds,
                        &actions,
                        &snapshot.editors,
                        &snapshot.checkboxes,
                    )?;
                }
            } else if node.kind == Kind::Slider {
                if let Some(slider) = snapshot.sliders.get(&change.key) {
                    apply_slider_node(tree, slider, node);
                } else {
                    apply_props(
                        tree,
                        id,
                        node.kind,
                        &change.props,
                        &binds,
                        &actions,
                        &snapshot.editors,
                        &snapshot.checkboxes,
                    )?;
                }
            } else {
                apply_props(
                    tree,
                    id,
                    node.kind,
                    &change.props,
                    &binds,
                    &actions,
                    &snapshot.editors,
                    &snapshot.checkboxes,
                )?;
            }
            apply_common_style(tree, id, node.kind, &node.props);
            if node.kind != Kind::Slider {
                crate::__view::refresh_hot_view_node(store, id, node.kind, &node.props);
            }
            report.changed_props += change.props.len();
        }
        let (view_id, instance_id) = (snapshot.view_id, snapshot.instance_id);
        remove_replaced(
            tree,
            &old_resolved,
            &resolved_new,
            &new_nodes,
            &mut snapshot.keys,
            &snapshot.components,
            |tree, key, id| {
                unregister_dynamic_node(view_id, instance_id, key, tree.id(), id);
                unregister_live_subtree(tree, id);
            },
        );
        let alive = |key: &String| snapshot.keys.contains_key(key);
        snapshot.buttons.retain(|key, _| alive(key));
        snapshot.editors.retain(|key, _| alive(key));
        snapshot.checkboxes.retain(|key, _| alive(key));
        snapshot.sliders.retain(|key, _| alive(key));
        report.removed += changes.removed.len();
        for added in &changes.added {
            let parent = added
                .parent
                .as_ref()
                .and_then(|key| snapshot.keys.get(key).copied())
                .or_else(|| added.parent.is_none().then_some(old_root_parent).flatten())
                .ok_or_else(|| {
                    HotError::NeedsRebuild(format!(
                        "no se encontró el padre del nodo nuevo {:?}",
                        added.node.key
                    ))
                })?;
            let mut ui = crate::UiContext::new(tree, &snapshot.scope, parent).map_err(|error| {
                HotError::NeedsRebuild(format!(
                    "no se pudo abrir el contexto para montar {:?}: {error}",
                    added.node.key
                ))
            })?;
            if let Some(store) = store {
                ui.set_context_store(store);
            }
            let mut flow_index = 0;
            mount_node(
                &mut ui,
                &added.node,
                &binds,
                &actions,
                &snapshot.editor_refs,
                &snapshot.flows,
                &mut flow_index,
                &snapshot.component_mounts,
                &mounted_components(&snapshot.components),
                Some(owner_id),
                &mut snapshot.nested_flows,
                &mut snapshot.keys,
                &mut snapshot.buttons,
                &mut snapshot.editors,
                &mut snapshot.checkboxes,
                &mut snapshot.sliders,
                &snapshot.image_sources,
            )?;
            for (key, id) in &snapshot.keys {
                if *key == added.node.key || find_static_template_node(&added.node, key).is_some() {
                    register_dynamic_node(
                        snapshot.view_id,
                        snapshot.instance_id,
                        key,
                        tree,
                        tree.id(),
                        *id,
                        &snapshot.scope,
                    );
                }
            }
            for (key, button) in &snapshot.buttons {
                if find_static_template_node(&added.node, key).is_some() {
                    register_dynamic_button(
                        snapshot.view_id,
                        snapshot.instance_id,
                        key,
                        tree,
                        button.clone(),
                        &snapshot.scope,
                    );
                }
            }
            snapshot
                .components
                .extend(take_flow_component_instances(owner_id));
            report.added += 1;
        }
        reconcile_flow_components(tree, &mut snapshot, &resolved_new, store, report)?;
        if let Some(mut siblings) = siblings {
            // Un flujo anidado se identifica por su posición en la plantilla.
            siblings.flows = (0..snapshot.nested_flows.len())
                .map(|index| {
                    let path = index.to_string();
                    let flow = snapshot
                        .nested_flows
                        .iter()
                        .find(|flow| flow.path == path)?;
                    Some(flow_group(tree, flow.widget))
                })
                .collect();
            report.reordered += siblings.arrange(
                tree,
                &resolved_new,
                &snapshot.keys,
                &mut snapshot.components,
            );
        }
        if let (Some(parent), Some(root)) = (
            old_root_parent,
            snapshot.keys.get(&resolved_new.key).copied(),
        ) && tree.contains(parent)
            && tree.contains(root)
        {
            tree.set_children(parent, &[root]);
        }
        snapshot.template_source = Some(new.clone());
        snapshot.resolved_template = Some(resolved_new.clone());
        snapshot
            .keys
            .retain(|key, _| new_nodes.contains_key(key.as_str()));
        snapshot
            .buttons
            .retain(|key, _| new_nodes.contains_key(key.as_str()));
        snapshot
            .editors
            .retain(|key, _| new_nodes.contains_key(key.as_str()));
        snapshot
            .checkboxes
            .retain(|key, _| new_nodes.contains_key(key.as_str()));
        snapshot
            .sliders
            .retain(|key, _| new_nodes.contains_key(key.as_str()));
        name_editors(
            tree.id(),
            &snapshot.scope,
            snapshot.view_id,
            &snapshot.editors,
        );
        registry.update(owner_id, snapshot);
    }
    Ok(())
}

/// Refresca los lectores de item y reconcilia el scope de la fila retenida.
///
/// La lista keyed invoca esta función para claves existentes: se conserva la
/// identidad de los widgets y solo se aplican las props cuya expresión
/// cambió al leer el nuevo item.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn update_flow_expression_values<T: Any>(
    tree: &mut WidgetTree,
    registry: &FlowNodeRegistry,
    row_parent: WidgetId,
    item: &T,
) {
    if !tree.contains(row_parent) {
        return;
    }
    let mut entries = registry.snapshot_entries();
    let Some((owner_id, root_snapshot)) = entries
        .iter()
        .find(|(_, snapshot)| snapshot.row_parent == Some(row_parent))
        .map(|(owner_id, snapshot)| (*owner_id, snapshot.clone()))
    else {
        return;
    };
    let mut updated_root = root_snapshot.clone();
    let mut image_sources_changed = false;
    for accessor in &updated_root.item_image_source_accessors {
        let Some(source) = accessor.read_source(item) else {
            continue;
        };
        if updated_root.image_sources.get(accessor.key) == Some(&source) {
            continue;
        }
        if let Some(id) = updated_root.keys.get(accessor.key).copied()
            && let Some(image) =
                LIVE_IMAGES.with(|images| images.borrow().get(&(tree.id(), id)).cloned())
        {
            image.borrow_mut().set_source(tree, source.clone());
            updated_root
                .image_sources
                .insert(accessor.key.to_owned(), source);
            image_sources_changed = true;
        }
    }
    if image_sources_changed {
        registry.update(owner_id, updated_root.clone());
        if let Some((_, snapshot)) = entries.iter_mut().find(|(owner, _)| *owner == owner_id) {
            *snapshot = updated_root;
        }
    }
    let values = root_snapshot
        .item_expression_accessors
        .iter()
        .filter_map(|accessor| accessor.read_spec(item))
        .map(|spec| (spec.name.to_owned(), spec))
        .collect::<std::collections::HashMap<_, _>>();
    if values.is_empty() && !image_sources_changed {
        return;
    }

    for (nested_owner, mut snapshot) in entries {
        let Some(parent) = snapshot.row_parent else {
            continue;
        };
        if !is_widget_within(tree, parent, row_parent) {
            continue;
        }
        let shadowed = snapshot
            .item_expression_accessors
            .iter()
            .map(|accessor| accessor.name)
            .collect::<std::collections::HashSet<_>>();
        for (name, spec) in &values {
            if (nested_owner == owner_id || !shadowed.contains(name.as_str()))
                && snapshot.expression_paths.contains(name)
            {
                snapshot.binds.insert(name.clone(), spec.clone());
            }
        }
        registry.update(nested_owner, snapshot);
    }

    let Some(snapshot) = registry
        .snapshot_entries()
        .into_iter()
        .find_map(|(owner, snapshot)| (owner == owner_id).then_some(snapshot))
    else {
        return;
    };
    let Some(template) = snapshot.template_source else {
        return;
    };
    let mut report = ApplyReport::default();
    if let Err(error) = apply_flow_template_changes(
        tree,
        registry,
        &template,
        &template,
        snapshot.store.as_ref(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &mut report,
        Some(owner_id),
    ) {
        eprintln!("[nui-hot] no se pudo refrescar una fila: {error}");
    }
}

#[cfg(debug_assertions)]
fn validate_refs(
    node: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    editor_refs: &std::collections::HashMap<String, crate::focus::EditorRef>,
) -> Result<(), HotError> {
    for (prop, value) in &node.props {
        match value {
            Value::Bind(name) if !binds.contains_key(name) => {
                return Err(HotError::NeedsRebuild(format!(
                    "bind no registrado: {name}"
                )));
            }
            Value::Action(name) => {
                if !actions
                    .get(name)
                    .is_some_and(|action| action.supports(*prop))
                {
                    return Err(HotError::NeedsRebuild(format!(
                        "action no registrada para {}: {name}",
                        prop.as_str()
                    )));
                }
            }
            Value::EditorRef(name) if !editor_refs.contains_key(name) => {
                return Err(HotError::NeedsRebuild(format!(
                    "editor_ref no registrado: {name}"
                )));
            }
            _ => {}
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => validate_refs(child, binds, actions, editor_refs)?,
            ViewChild::If(flow) => {
                validate_refs(&flow.then_node, binds, actions, editor_refs)?;
                if let Some(node) = &flow.else_node {
                    validate_refs(node, binds, actions, editor_refs)?;
                }
                validate_nodes(&flow.then_node)?;
                if let Some(node) = &flow.else_node {
                    validate_nodes(node)?;
                }
            }
            ViewChild::For(flow) => {
                if !binds.contains_key(&flow.each) {
                    return Err(HotError::NeedsRebuild(format!(
                        "ruta no registrada en el binario: {}",
                        flow.each
                    )));
                }
                validate_nodes(&flow.body)?;
            }
            ViewChild::Component { .. } => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_binding_mounts(
    node: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    for (prop, value) in &node.props {
        let Value::Bind(path) = value else {
            continue;
        };
        let spec = binds
            .get(path)
            .ok_or_else(|| HotError::NeedsRebuild(format!("bind no registrado: {path}")))?;
        let supported = match (node.kind, prop) {
            (Kind::Text, PropName::Text) => true,
            (Kind::TextField | Kind::TextArea, PropName::Text) => {
                spec.mount_editor.is_some() && spec.editor_change.is_some()
            }
            (Kind::Checkbox, PropName::Checked) => spec.mount_checkbox.is_some(),
            (Kind::Switch, PropName::Checked) => spec.mount_switch.is_some(),
            (Kind::Slider, PropName::Value) => spec.mount_slider.is_some(),
            _ => true,
        };
        if !supported {
            let reason = match node.kind {
                Kind::TextField | Kind::TextArea => {
                    format!("bind de editor no compatible: {path}")
                }
                Kind::Checkbox => format!("bind bool no registrado: {path}"),
                Kind::Switch => format!("bind bool no registrado para Switch: {path}"),
                Kind::Slider => format!("bind f32 no registrado para Slider: {path}"),
                _ => format!("bind no compatible con {}: {path}", node.kind.as_str()),
            };
            return Err(HotError::NeedsRebuild(reason));
        }
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => validate_binding_mounts(child, binds)?,
            ViewChild::If(flow) => {
                validate_binding_mounts(&flow.then_node, binds)?;
                if let Some(other) = &flow.else_node {
                    validate_binding_mounts(other, binds)?;
                }
            }
            // El cuerpo de `for` tiene su propio entorno tipado por fila y se
            // valida contra los snapshots activos del FlowNodeRegistry.
            ViewChild::For(_) | ViewChild::Component { .. } => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn validate_uninstantiated_flow_bind_changes(
    old: &ViewNode,
    new: &ViewNode,
    global_binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    for (prop, value) in &new.props {
        let Value::Bind(path) = value else {
            continue;
        };
        let unchanged = find_node_by_key(old, &new.key).is_some_and(|old_node| {
            old_node.props.iter().any(|(old_prop, old_value)| {
                old_prop == prop && old_value == &Value::Bind(path.clone())
            })
        });
        if unchanged {
            continue;
        }
        let Some(spec) = global_binds.get(path) else {
            return Err(HotError::NeedsRebuild(format!(
                "no se puede validar el bind local {path} de un flujo sin instancias montadas"
            )));
        };
        let supported = match (new.kind, prop) {
            (Kind::Text, PropName::Text) => true,
            (Kind::TextField | Kind::TextArea, PropName::Text) => {
                spec.mount_editor.is_some() && spec.editor_change.is_some()
            }
            (Kind::Checkbox, PropName::Checked) => spec.mount_checkbox.is_some(),
            (Kind::Switch, PropName::Checked) => spec.mount_switch.is_some(),
            (Kind::Slider, PropName::Value) => spec.mount_slider.is_some(),
            _ => true,
        };
        if !supported {
            return Err(HotError::NeedsRebuild(format!(
                "bind {path} no es compatible con {} en un flujo sin instancias montadas",
                new.kind.as_str()
            )));
        }
    }
    for child in &new.children {
        match child {
            ViewChild::Node(child) => {
                validate_uninstantiated_flow_bind_changes(old, child, global_binds)?
            }
            ViewChild::If(flow) => {
                validate_uninstantiated_flow_bind_changes(old, &flow.then_node, global_binds)?;
                if let Some(other) = &flow.else_node {
                    validate_uninstantiated_flow_bind_changes(old, other, global_binds)?;
                }
            }
            ViewChild::For(_) | ViewChild::Component { .. } => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments)]
fn validate_changed_runtime_handles(
    tree: &WidgetTree,
    old: &ViewNode,
    new: &ViewNode,
    keys: &std::collections::HashMap<String, WidgetId>,
    buttons: &ButtonMap,
    editors: &std::collections::HashMap<String, EditorHandle>,
    checkboxes: &CheckboxMap,
    sliders: &SliderMap,
) -> Result<(), HotError> {
    for change in diff(old, new).changed_props {
        let (Some(&id), Some(node), Some(old_node)) = (
            keys.get(&change.key),
            find_node_by_key(new, &change.key),
            find_node_by_key(old, &change.key),
        ) else {
            continue;
        };
        if !tree.contains(id) {
            continue;
        }
        let needs_remount = requires_control_remount(old_node, node, &change.props);
        if needs_remount && tree.parent(id).is_none() {
            return Err(HotError::NeedsRebuild(format!(
                "el control {:?} no tiene padre para reemplazarlo de forma hot",
                node.key
            )));
        }
        let missing_handle = match node.kind {
            Kind::Button => !buttons.contains_key(&change.key),
            Kind::TextField | Kind::TextArea => {
                !needs_remount && !editors.contains_key(&change.key)
            }
            Kind::Checkbox => !needs_remount && !checkboxes.contains_key(&change.key),
            Kind::Switch => {
                !needs_remount
                    && !LIVE_SWITCHES
                        .with(|switches| switches.borrow().contains_key(&(tree.id(), id)))
            }
            Kind::Slider => !needs_remount && !sliders.contains_key(&change.key),
            Kind::Image => {
                !LIVE_IMAGES.with(|images| images.borrow().contains_key(&(tree.id(), id)))
            }
            _ => false,
        };
        if missing_handle {
            return Err(HotError::NeedsRebuild(format!(
                "handle de {:?} no registrado para {:?}",
                node.kind, node.key
            )));
        }
        if node.kind == Kind::Image
            && change.props.iter().any(|(prop, _)| *prop == PropName::Src)
            && !matches!(
                node.props
                    .iter()
                    .find_map(|(prop, value)| (*prop == PropName::Src).then_some(value)),
                Some(Value::Str(_))
            )
        {
            return Err(HotError::NeedsRebuild(
                "cambió el código de Image.src a una expresión Rust no registrada; los lectores tipados compilados siguen admitiendo cambios de datos"
                    .into(),
            ));
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn apply_slider_node(tree: &mut WidgetTree, handle: &SliderHandleRef, node: &ViewNode) {
    let number = |wanted| {
        node.props.iter().find_map(|(prop, value)| {
            (*prop == wanted)
                .then_some(value)
                .and_then(|value| match value {
                    Value::Num(number) => Some(*number as f32),
                    _ => None,
                })
        })
    };
    let label = node
        .props
        .iter()
        .find_map(|(prop, value)| match (prop, value) {
            (PropName::A11yLabel, Value::Str(label)) => Some(label.clone()),
            _ => None,
        })
        .or_else(|| {
            node.props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::Label, Value::Str(label)) => Some(label.clone()),
                    _ => None,
                })
        })
        .unwrap_or_default();
    let min = number(PropName::Min).unwrap_or(0.0);
    let max = number(PropName::Max).unwrap_or(100.0);
    let step = number(PropName::Step);
    let width = number(PropName::Width).unwrap_or(200.0);

    let mut handle = handle.borrow_mut();
    handle.set_accessible_label(label);
    handle.set_range(tree, min, max, step);
    handle.set_width(tree, width);
}

#[cfg(debug_assertions)]
fn validate_nodes(node: &ViewNode) -> Result<(), HotError> {
    fn back_is_root(node: &ViewNode, is_root: bool) -> Result<(), HotError> {
        if !is_root && node.props.iter().any(|(prop, _)| *prop == PropName::OnBack) {
            return Err(HotError::NeedsRebuild(
                "`on_back` solo se admite en el contenedor raíz de la vista".into(),
            ));
        }
        for child in &node.children {
            match child {
                ViewChild::Node(child) => back_is_root(child, false)?,
                ViewChild::If(flow) => {
                    back_is_root(&flow.then_node, false)?;
                    if let Some(other) = &flow.else_node {
                        back_is_root(other, false)?;
                    }
                }
                ViewChild::For(flow) => back_is_root(&flow.body, false)?,
                ViewChild::Component { .. } => {}
            }
        }
        Ok(())
    }
    back_is_root(node, true)?;
    let text_prop = node.props.iter().find(|(prop, _)| *prop == PropName::Text);
    if node.props.iter().any(|(prop, value)| {
        *prop == PropName::A11yLabel && !matches!(value, Value::Str(_) | Value::Expr(_))
    }) {
        return Err(HotError::NeedsRebuild(format!(
            "a11y_label inválido en {:?}",
            node.key
        )));
    }
    match node.kind {
        Kind::Text => match text_prop.map(|(_, value)| value) {
            Some(Value::Str(_) | Value::Bind(_) | Value::Expr(_)) => {}
            _ => {
                return Err(HotError::NeedsRebuild(format!(
                    "falta text válido en {:?}",
                    node.key
                )));
            }
        },
        Kind::Button => match text_prop.map(|(_, value)| value) {
            Some(Value::Str(_) | Value::Expr(_)) => {}
            _ => {
                return Err(HotError::NeedsRebuild(format!(
                    "falta text válido en el botón {:?}",
                    node.key
                )));
            }
        },
        Kind::TextField | Kind::TextArea => match text_prop.map(|(_, value)| value) {
            None | Some(Value::Bind(_) | Value::Str(_) | Value::Expr(_)) => {}
            _ => {
                return Err(HotError::NeedsRebuild(format!(
                    "falta text válido en {:?}",
                    node.key
                )));
            }
        },
        Kind::Slider => {
            let has_value = node
                .props
                .iter()
                .any(|(prop, value)| *prop == PropName::Value && matches!(value, Value::Bind(_)));
            if !has_value {
                return Err(HotError::NeedsRebuild(format!(
                    "falta bind(value) en el Slider {:?}",
                    node.key
                )));
            }
            for (prop, name) in [(PropName::Min, "min"), (PropName::Max, "max")] {
                if !node.props.iter().any(|(found, value)| {
                    *found == prop && matches!(value, Value::Num(_) | Value::Expr(_))
                }) {
                    return Err(HotError::NeedsRebuild(format!(
                        "falta {name} en el Slider {:?}",
                        node.key
                    )));
                }
            }
            if !node.props.iter().any(|(prop, value)| {
                matches!(
                    (prop, value),
                    (
                        PropName::Label | PropName::A11yLabel,
                        Value::Str(_) | Value::Expr(_)
                    )
                )
            }) {
                return Err(HotError::NeedsRebuild(format!(
                    "falta label o a11y_label en el Slider {:?}",
                    node.key
                )));
            }
        }
        Kind::Checkbox => {
            if !node.props.iter().any(|(prop, value)| {
                *prop == PropName::Label && matches!(value, Value::Str(_) | Value::Expr(_))
            }) {
                return Err(HotError::NeedsRebuild(format!(
                    "falta label válido en el Checkbox {:?}",
                    node.key
                )));
            }
        }
        Kind::Switch => {
            if !node.props.iter().any(|(prop, value)| {
                *prop == PropName::Label && matches!(value, Value::Str(_) | Value::Expr(_))
            }) {
                return Err(HotError::NeedsRebuild(format!(
                    "falta label válido en el Switch {:?}",
                    node.key
                )));
            }
            if !node
                .props
                .iter()
                .any(|(prop, value)| *prop == PropName::Checked && matches!(value, Value::Bind(_)))
            {
                return Err(HotError::NeedsRebuild(format!(
                    "falta bind(checked) en el Switch {:?}",
                    node.key
                )));
            }
        }
        Kind::Image => {
            if !node.props.iter().any(|(prop, value)| {
                *prop == PropName::Src && matches!(value, Value::Str(_) | Value::Expr(_))
            }) {
                return Err(HotError::NeedsRebuild(format!(
                    "falta src válido en la imagen {:?}",
                    node.key
                )));
            }
        }
        Kind::Column | Kind::Row | Kind::Scroll => {}
    }
    for child in &node.children {
        match child {
            ViewChild::Node(child) => validate_nodes(child)?,
            ViewChild::If(flow) => {
                validate_nodes(&flow.then_node)?;
                if let Some(node) = &flow.else_node {
                    validate_nodes(node)?;
                }
            }
            ViewChild::For(flow) => validate_nodes(&flow.body)?,
            ViewChild::Component { .. } => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn apply_props(
    tree: &mut WidgetTree,
    id: WidgetId,
    kind: Kind,
    props: &[(PropName, Option<Value>)],
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    editors: &std::collections::HashMap<String, EditorHandle>,
    checkboxes: &CheckboxMap,
) -> Result<(), HotError> {
    match kind {
        Kind::Column | Kind::Row | Kind::Scroll => {
            apply_container_props(tree, id, kind, props, actions)?;
            if kind == Kind::Scroll {
                let direction = props
                    .iter()
                    .find_map(|(prop, value)| {
                        (*prop == PropName::Direction).then(|| string(value).unwrap_or("vertical"))
                    })
                    .unwrap_or("vertical");
                tree.set_scroll_policy(
                    id,
                    if direction == "horizontal" {
                        engine::tree::ScrollPolicy::HORIZONTAL
                    } else {
                        engine::tree::ScrollPolicy::VERTICAL
                    },
                );
                let mut style = tree.style(id).clone();
                style.flex_direction = if direction == "horizontal" {
                    engine::taffy::FlexDirection::Row
                } else {
                    engine::taffy::FlexDirection::Column
                };
                tree.set_style(id, style);
            }
            Ok(())
        }
        Kind::Image => {
            let image = LIVE_IMAGES
                .with(|images| images.borrow().get(&(tree.id(), id)).cloned())
                .ok_or_else(|| HotError::NeedsRebuild("handle de imagen no registrado".into()))?;
            let mut image = image.borrow_mut();
            let mut bounds = image.bounds();
            let mut bounds_changed = false;
            for (prop, value) in props {
                match (prop, value) {
                    (PropName::Src, Some(Value::Str(path))) => image.set_source(tree, path.clone()),
                    (PropName::Src, Some(Value::Expr(_))) => {
                        return Err(HotError::NeedsRebuild(
                            "Image.src necesita su lector tipado compilado; no se puede instalar una expresión Rust nueva desde IR"
                                .into(),
                        ));
                    }
                    (PropName::Src, None) => {
                        return Err(HotError::NeedsRebuild("se quitó src de Image".into()));
                    }
                    (PropName::Fit, Some(Value::Str(value))) => image.set_fit(
                        tree,
                        match value.as_str() {
                            "cover" => crate::Fit::Cover,
                            "fill" => crate::Fit::Fill,
                            "none" => crate::Fit::None,
                            _ => crate::Fit::Contain,
                        },
                    ),
                    (PropName::Width, value) => {
                        bounds[0] = number(value);
                        bounds_changed = true;
                    }
                    (PropName::Height, value) => {
                        bounds[1] = number(value);
                        bounds_changed = true;
                    }
                    (PropName::Radius, value) => {
                        image.set_radius(tree, number(value).unwrap_or(0.0));
                    }
                    (PropName::Placeholder, Some(Value::Color(rgb, alpha))) => {
                        image.set_placeholder(tree, crate::__view::srgb_rgba_from_hex(*rgb, *alpha))
                    }
                    _ => {}
                }
            }
            if bounds_changed {
                image.set_bounds(tree, bounds[0], bounds[1]);
            }
            Ok(())
        }
        Kind::Text => apply_text_props(tree, id, props, binds),
        Kind::TextField | Kind::TextArea | Kind::Checkbox => {
            apply_control_props(tree, id, kind, props, binds, editors, checkboxes)
        }
        Kind::Switch => apply_switch_props(tree, id, props),
        Kind::Slider => Err(HotError::NeedsRebuild(
            "no hay handle compilado para actualizar el Slider".into(),
        )),
        Kind::Button => {
            apply_button_props(tree, id, props);
            Ok(())
        }
    }
}

#[cfg(debug_assertions)]
fn apply_switch_props(
    tree: &mut WidgetTree,
    id: WidgetId,
    props: &[(PropName, Option<Value>)],
) -> Result<(), HotError> {
    let handle = LIVE_SWITCHES.with(|switches| switches.borrow().get(&(tree.id(), id)).cloned());
    let Some(handle) = handle else {
        return Err(HotError::NeedsRebuild(
            "handle de Switch no registrado".into(),
        ));
    };
    for (prop, value) in props {
        match (prop, value) {
            (PropName::Label, Some(Value::Str(label))) => {
                set_descendant_label(tree, id, label);
            }
            (PropName::A11yLabel, Some(Value::Str(label))) => {
                handle.borrow_mut().set_accessible_label(label.clone());
            }
            (PropName::OnChange, _) | (PropName::Checked, _) => {
                return Err(HotError::NeedsRebuild(
                    "el bind/action del Switch requiere remontar solo el control".into(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn requires_control_remount(
    old: &ViewNode,
    new: &ViewNode,
    changed: &[(PropName, Option<Value>)],
) -> bool {
    let changed_prop = |wanted| changed.iter().any(|(prop, _)| *prop == wanted);
    match new.kind {
        Kind::TextField | Kind::TextArea => {
            changed_prop(PropName::EditorRef)
                || changed_prop(PropName::Text)
                    && (matches!(
                        old.props
                            .iter()
                            .find_map(|(prop, value)| (*prop == PropName::Text).then_some(value)),
                        Some(Value::Bind(_))
                    ) || matches!(
                        new.props
                            .iter()
                            .find_map(|(prop, value)| (*prop == PropName::Text).then_some(value)),
                        Some(Value::Bind(_))
                    ))
        }
        // These controls capture their change callback at mount time and do
        // not expose a stable setter. Remount only the control when its
        // callback changes; bindings retain the model's current value.
        Kind::Checkbox => changed_prop(PropName::Checked) || changed_prop(PropName::OnChange),
        Kind::Switch => changed_prop(PropName::Checked) || changed_prop(PropName::OnChange),
        Kind::Slider => changed_prop(PropName::Value) || changed_prop(PropName::OnChange),
        _ => false,
    }
}

#[cfg(debug_assertions)]
fn apply_editor_event_handlers(
    node: &ViewNode,
    changed: &[(PropName, Option<Value>)],
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    editors: &std::collections::HashMap<String, EditorHandle>,
) -> Result<(), HotError> {
    if !matches!(node.kind, Kind::TextField | Kind::TextArea)
        || !changed.iter().any(|(prop, _)| {
            matches!(
                prop,
                PropName::OnSubmit
                    | PropName::OnChange
                    | PropName::OnEnter
                    | PropName::OnBackspaceAtStart
            )
        })
    {
        return Ok(());
    }
    let action_for = |wanted| -> Result<Option<ActionFn>, HotError> {
        match node
            .props
            .iter()
            .find_map(|(prop, value)| (*prop == wanted).then_some(value))
        {
            Some(Value::Action(name)) => actions
                .get(name)
                .filter(|action| action.supports(wanted))
                .cloned()
                .map(Some)
                .ok_or_else(|| {
                    HotError::NeedsRebuild(format!(
                        "action no registrada para {}: {name}",
                        wanted.as_str()
                    ))
                }),
            None => Ok(None),
            Some(_) => Err(HotError::NeedsRebuild(format!(
                "handler inválido para {:?} en {:?}",
                wanted, node.key
            ))),
        }
    };
    let on_enter = action_for(PropName::OnEnter)?.map(|action| {
        Box::new(
            move |tree: &mut WidgetTree, snapshot: &engine::text_edit::TextEditSnapshot| {
                let _ = tree;
                action.enter(snapshot).unwrap_or(false)
            },
        ) as engine::text_field::EnterInterceptor
    });
    let on_backspace = action_for(PropName::OnBackspaceAtStart)?.map(|action| {
        Box::new(
            move |tree: &mut WidgetTree, snapshot: &engine::text_edit::TextEditSnapshot| {
                let _ = tree;
                let _ = action.backspace_at_start(snapshot);
            },
        ) as engine::text_field::BackspaceAtStartHandler
    });
    let on_change_action = action_for(PropName::OnChange)?;
    let bound_change = node.props.iter().find_map(|(prop, value)| {
        (*prop == PropName::Text)
            .then_some(value)
            .and_then(|value| match value {
                Value::Bind(name) => binds.get(name).and_then(|spec| spec.editor_change.clone()),
                _ => None,
            })
    });
    let on_change = if bound_change.is_some() || on_change_action.is_some() {
        Some(Box::new(move |tree: &mut WidgetTree, text: &str| {
            if let Some(change) = &bound_change {
                change(text.to_owned());
            }
            if let Some(action) = &on_change_action {
                action.invoke();
            }
            let _ = tree;
        })
            as crate::controls::text_field::TreeChangeCallback)
    } else {
        None
    };
    let on_submit = if node.kind == Kind::TextField {
        action_for(PropName::OnSubmit)?.map(|action| {
            Box::new(move |tree: &mut WidgetTree, _text: &str| {
                action.invoke();
                let _ = tree;
            }) as crate::controls::text_field::TreeChangeCallback
        })
    } else {
        None
    };
    match (node.kind, editors.get(&node.key)) {
        (Kind::TextField, Some(EditorHandle::TextField(handle))) => {
            handle.borrow().set_on_change_with_tree(on_change);
            handle.borrow().set_on_submit_with_tree(on_submit);
            handle.borrow().set_on_enter_intercept(on_enter);
            handle.borrow().set_on_backspace_at_start(on_backspace);
        }
        (Kind::TextArea, Some(EditorHandle::TextArea(handle))) => {
            handle.borrow().set_on_change_with_tree(on_change);
            handle.borrow().set_on_enter_intercept(on_enter);
            handle.borrow().set_on_backspace_at_start(on_backspace);
        }
        _ => {
            return Err(HotError::NeedsRebuild(format!(
                "handle de editor no registrado para {:?}",
                node.key
            )));
        }
    }
    Ok(())
}

/// Edición y foco de un editor que otro sustituye.
#[cfg(debug_assertions)]
struct EditorState {
    /// `None` si alguno de los dos es sensible: solo se traslada el foco.
    edition: Option<crate::restore::editor::Carried>,
    /// Tenía el foco; dentro, si además tenía el teclado.
    focus: Option<bool>,
}

#[cfg(debug_assertions)]
impl EditorState {
    fn take(tree: &WidgetTree, old: &EditorHandle, new: &EditorHandle, focus: bool) -> Self {
        let widget = editor_widget_id(old);
        let (before, now) = (old.access(), new.access());
        let allowed = [&before, &now].into_iter().all(|access| {
            access
                .as_ref()
                .is_some_and(|access| access.restores_focus())
        });
        let edition = before
            .filter(|_| {
                !old.holds_sensitive()
                    && !new.holds_sensitive()
                    && is_text_area(old) == is_text_area(new)
            })
            .and_then(|access| {
                crate::restore::editor::Carried::take(access, is_text_area(old), old.model())
            });
        Self {
            edition,
            focus: (focus && allowed && tree.focused() == Some(widget))
                .then(|| tree.ime_active() == Some(widget)),
        }
    }

    /// `created` son las señales que nacieron con el editor nuevo.
    fn give(
        self,
        tree: &mut WidgetTree,
        editor: &EditorHandle,
        created: &std::collections::HashSet<usize>,
    ) {
        if let (Some(edition), Some(access)) = (&self.edition, editor.access()) {
            crate::restore::editor::Carried::track(&*access);
            // Una señal creada en una función auxiliar no se reconoce como del
            // componente. Lo es si la anterior murió con él y a la nueva nadie
            // le asignó un valor.
            let orphan = edition.model().is_none();
            edition.give(
                access,
                is_text_area(editor),
                editor.model(),
                |signal| {
                    created.contains(&signal.state_address()) || orphan && signal.version() == 0
                },
                tree,
            );
        }
        if let Some(keyboard) = self.focus {
            tree.restore_focus(editor_widget_id(editor), keyboard);
        }
    }
}

#[cfg(debug_assertions)]
fn is_text_area(editor: &EditorHandle) -> bool {
    matches!(editor, EditorHandle::TextArea(_))
}

/// Clave provisional de un control mientras convive con el que sustituye.
#[cfg(debug_assertions)]
const STAGED_KEY: &str = "__nui_hot_control_";

/// Registro del editor en la restauración, igual que el código de `view!`: tras
/// protegerlo y enlazarlo.
#[cfg(debug_assertions)]
fn register_view_editor(
    ui: &crate::UiContext<'_>,
    node: &ViewNode,
    editor: &EditorHandle,
    binds: &std::collections::HashMap<String, BindSpec>,
) {
    if !node.restores_editor() {
        return;
    }
    let model = node.props.iter().find_map(|(prop, value)| match value {
        Value::Bind(name) if *prop == PropName::Text => {
            binds.get(name).and_then(BindSpec::text_signal)
        }
        _ => None,
    });
    let _ = crate::restore::__view_editor(ui, &node.key, editor, model);
}

#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments)]
fn remount_control_node(
    tree: &mut WidgetTree,
    node: &ViewNode,
    old_id: WidgetId,
    scope: &Scope,
    store: Option<&ContextStore>,
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    editor_refs: &std::collections::HashMap<String, crate::focus::EditorRef>,
    keys: &mut std::collections::HashMap<String, WidgetId>,
    buttons: &mut ButtonMap,
    editors: &mut std::collections::HashMap<String, EditorHandle>,
    checkboxes: &mut CheckboxMap,
    sliders: &mut SliderMap,
) -> Result<(WidgetId, usize), HotError> {
    let parent = tree.parent(old_id).ok_or_else(|| {
        HotError::NeedsRebuild(format!(
            "el control {:?} no tiene padre para reemplazarlo de forma hot",
            node.key
        ))
    })?;
    let index = tree
        .children(parent)
        .iter()
        .position(|child| *child == old_id)
        .unwrap_or(tree.children(parent).len());
    let focused = tree.focused();
    let temporary_key = format!("{STAGED_KEY}{}", next_view_instance_id());
    let mut staged_node = node.clone();
    staged_node.key = temporary_key.clone();
    let mut staged_scope = scope.child();
    let stage_result = (|| {
        let mut ui = crate::UiContext::new(tree, &staged_scope, parent).map_err(|error| {
            HotError::NeedsRebuild(format!(
                "no se pudo abrir el contexto para reemplazar {:?}: {error}",
                node.key
            ))
        })?;
        if let Some(store) = store {
            ui.set_context_store(store);
        }
        let mut nested_flows = Vec::new();
        let mut staged_keys = std::collections::HashMap::new();
        mount_node(
            &mut ui,
            &staged_node,
            binds,
            actions,
            editor_refs,
            &std::collections::HashMap::new(),
            &mut 0,
            &std::collections::HashMap::new(),
            &std::collections::HashMap::new(),
            None,
            &mut nested_flows,
            &mut staged_keys,
            buttons,
            editors,
            checkboxes,
            sliders,
            &std::collections::HashMap::new(),
        )?;
        let id = *staged_keys.get(&temporary_key).ok_or_else(|| {
            HotError::NeedsRebuild(format!(
                "el montaje de reemplazo no registró {:?}",
                node.key
            ))
        })?;
        mount_common_style(tree, id, node.kind, &node.props, &staged_scope);
        crate::__view::refresh_hot_view_node(store, id, node.kind, &node.props);
        Ok(id)
    })();
    let new_id = match stage_result {
        Ok(id) => id,
        Err(error) => {
            staged_scope.dismount(tree);
            buttons.remove(&temporary_key);
            editors.remove(&temporary_key);
            checkboxes.remove(&temporary_key);
            sliders.remove(&temporary_key);
            return Err(error);
        }
    };

    let focus = tree.focused() == focused;
    let old_editor = editors.get(&node.key).cloned();
    let state = old_editor
        .as_ref()
        .zip(editors.get(&temporary_key))
        .map(|(old, new)| EditorState::take(tree, old, new, focus));
    let focus = focus && focused == Some(old_id);
    if let Some(editor) = &old_editor {
        editor.retire();
    }
    unregister_live_subtree(tree, old_id);
    tree.remove(old_id);
    let replaced = REMOUNTED.with(|scopes| scopes.borrow_mut().remove(&(tree.id(), old_id)));
    if let Some(mut replaced) = replaced {
        replaced.dismount(tree);
    }
    REMOUNTED
        .with(|scopes| (scopes.borrow_mut()).insert((tree.id(), new_id), staged_scope.clone()));
    let tree_id = tree.id();
    staged_scope.on_release(move || {
        REMOUNTED.with(|scopes| scopes.borrow_mut().remove(&(tree_id, new_id)));
    });
    keys.remove(&node.key);
    keys.insert(node.key.clone(), new_id);
    buttons.promote_temporary(&temporary_key, &node.key);
    editors.promote_temporary(&temporary_key, &node.key);
    checkboxes.promote_temporary(&temporary_key, &node.key);
    sliders.promote_temporary(&temporary_key, &node.key);
    let mut children = tree.children(parent).to_vec();
    children.retain(|child| *child != new_id);
    children.insert(index.min(children.len()), new_id);
    tree.set_children(parent, &children);
    match (state, editors.get(&node.key)) {
        (Some(state), Some(editor)) => {
            let ui = crate::UiContext::new(tree, &staged_scope, parent)
                .map_err(|error| HotError::NeedsRebuild(error.to_string()))?;
            register_view_editor(&ui, node, editor, binds);
            // Sus señales ya existían: ninguna nació con el control.
            state.give(tree, editor, &std::collections::HashSet::new());
        }
        _ if focus => {
            tree.restore_focus(new_id, false);
        }
        _ => {}
    }
    Ok((new_id, index))
}

#[cfg(debug_assertions)]
trait KeyedHandleMap {
    fn promote_temporary(&mut self, temporary: &str, key: &str);
}

#[cfg(debug_assertions)]
impl KeyedHandleMap for ButtonMap {
    fn promote_temporary(&mut self, temporary: &str, key: &str) {
        if let Some(handle) = self.remove(temporary) {
            self.insert(key.to_owned(), handle);
        }
    }
}

#[cfg(debug_assertions)]
impl KeyedHandleMap for std::collections::HashMap<String, EditorHandle> {
    fn promote_temporary(&mut self, temporary: &str, key: &str) {
        if let Some(handle) = self.remove(temporary) {
            self.insert(key.to_owned(), handle);
        }
    }
}

#[cfg(debug_assertions)]
impl KeyedHandleMap for CheckboxMap {
    fn promote_temporary(&mut self, temporary: &str, key: &str) {
        if let Some(handle) = self.remove(temporary) {
            self.insert(key.to_owned(), handle);
        }
    }
}

#[cfg(debug_assertions)]
impl KeyedHandleMap for SliderMap {
    fn promote_temporary(&mut self, temporary: &str, key: &str) {
        if let Some(handle) = self.remove(temporary) {
            self.insert(key.to_owned(), handle);
        }
    }
}

#[cfg(debug_assertions)]
fn apply_container_props(
    tree: &mut WidgetTree,
    id: WidgetId,
    kind: Kind,
    props: &[(PropName, Option<Value>)],
    actions: &std::collections::HashMap<String, ActionFn>,
) -> Result<(), HotError> {
    let mut style = tree.style(id).clone();
    let mut paint: Option<Paint> = None;
    for (prop, value) in props {
        match prop {
            PropName::Padding => style.padding = uniform_rect(number(value).unwrap_or(0.0)),
            PropName::Gap => style.gap = uniform_size(number(value).unwrap_or(0.0)),
            PropName::Radius => tree.set_corner_radius(id, number(value).unwrap_or(0.0)),
            PropName::Width => style.size.width = dimension(value),
            PropName::Height => style.size.height = dimension(value),
            PropName::Grow => style.flex_grow = number(value).unwrap_or(0.0),
            PropName::Shrink => style.flex_shrink = number(value).unwrap_or(1.0),
            PropName::Align => {
                style.align_items = match string(value).unwrap_or("stretch") {
                    "start" => AlignItems::FLEX_START,
                    "center" => AlignItems::CENTER,
                    "end" => AlignItems::FLEX_END,
                    _ => AlignItems::STRETCH,
                }
            }
            PropName::Justify => {
                style.justify_content = match string(value).unwrap_or("start") {
                    "start" => JustifyContent::FLEX_START,
                    "center" => JustifyContent::CENTER,
                    "end" => JustifyContent::FLEX_END,
                    "between" => JustifyContent::SPACE_BETWEEN,
                    _ => JustifyContent::FLEX_START,
                }
            }
            PropName::Background => {
                paint = Some(match value {
                    Some(Value::Color(rgb, alpha)) => Paint::Solid {
                        color: crate::__view::srgb_rgba_from_hex(*rgb, *alpha),
                    },
                    _ => Paint::None,
                });
            }
            PropName::OnClick if matches!(kind, Kind::Column | Kind::Row) => {
                let handler = match value {
                    Some(Value::Action(name)) => {
                        let action = actions.get(name).cloned().ok_or_else(|| {
                            HotError::NeedsRebuild(format!("action no registrada: {name}"))
                        })?;
                        Some(Box::new(move |_tree: &mut WidgetTree, _id| {
                            action.invoke();
                        }) as engine::ClickHandler)
                    }
                    None => None,
                    Some(_) => {
                        return Err(HotError::NeedsRebuild(format!(
                            "handler on_click inválido en {:?}",
                            kind
                        )));
                    }
                };
                // WidgetTree reemplaza el slot, pero todavía no expone una
                // operación para quitarlo; al quitar una action en hot reload
                // dejamos un handler inocuo en vez de retener la anterior.
                tree.set_on_click(id, handler.unwrap_or_else(|| Box::new(|_tree, _id| {})));
            }
            _ => {}
        }
    }
    if kind == Kind::Scroll && style.flex_grow > 0.0 {
        style.min_size.height = LengthPercentageAuto::length(0.0);
    }
    tree.set_style(id, style);
    if let Some(paint) = paint {
        tree.set_paint(id, paint);
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn apply_text_props(
    tree: &mut WidgetTree,
    id: WidgetId,
    props: &[(PropName, Option<Value>)],
    binds: &std::collections::HashMap<String, BindSpec>,
) -> Result<(), HotError> {
    let mut paint = tree.paint(id).clone();
    let Paint::Text {
        content,
        font_size,
        color,
        weight,
        ..
    } = &mut paint
    else {
        return Ok(());
    };
    let mut rebind: Option<BindMount> = None;
    for (prop, value) in props {
        match prop {
            PropName::Text => match value {
                Some(Value::Str(text)) => *content = text.clone(),
                Some(Value::Bind(name)) => {
                    let spec = binds.get(name).ok_or_else(|| {
                        HotError::NeedsRebuild(format!("bind no registrado: {name}"))
                    })?;
                    *content = spec.current_text();
                    rebind = Some(spec.mount.clone());
                }
                Some(_) => {}
                None => content.clear(),
            },
            PropName::FontSize => match number(value) {
                Some(value) => *font_size = value,
                None => *font_size = crate::compose::DEFAULT_TEXT_FONT_SIZE,
            },
            PropName::Color => match value {
                Some(Value::Color(rgb, alpha)) => {
                    *color = crate::__view::srgb_rgba_from_hex(*rgb, *alpha);
                }
                Some(_) => {}
                None => *color = crate::compose::DEFAULT_TEXT_COLOR,
            },
            PropName::Weight => match string(value) {
                Some("bold") => *weight = Some(700.0),
                Some("regular") | None => *weight = None,
                _ => {}
            },
            _ => {}
        }
    }
    tree.set_paint(id, paint);
    if let Some(mount) = rebind {
        mount(tree, id);
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn apply_button_props(tree: &mut WidgetTree, id: WidgetId, props: &[(PropName, Option<Value>)]) {
    for (prop, value) in props {
        if *prop == PropName::Text
            && let Some(Value::Str(label)) = value
        {
            set_button_label(tree, id, label);
        }
    }
}

#[cfg(debug_assertions)]
type ButtonViewStyle = (Option<[f32; 4]>, Option<[f32; 4]>, Option<f32>, Option<f32>);

#[cfg(debug_assertions)]
fn button_style(node: &ViewNode) -> ButtonViewStyle {
    let color = |wanted| {
        node.props.iter().find_map(|(prop, value)| {
            if *prop != wanted {
                return None;
            }
            match value {
                Value::Color(rgb, alpha) => {
                    let c = crate::__view::srgb_rgba_from_hex(*rgb, *alpha);
                    Some(c)
                }
                _ => None,
            }
        })
    };
    let number = |wanted| {
        node.props.iter().find_map(|(prop, value)| {
            if *prop != wanted {
                return None;
            }
            match value {
                Value::Num(number) => Some(*number as f32),
                _ => None,
            }
        })
    };
    (
        color(PropName::Background),
        color(PropName::Color),
        number(PropName::Radius),
        number(PropName::FontSize),
    )
}

#[cfg(debug_assertions)]
fn apply_button_node(
    tree: &mut WidgetTree,
    handle: &ButtonHandleRef,
    node: &ViewNode,
    actions: &std::collections::HashMap<String, ActionFn>,
) {
    for (prop, value) in &node.props {
        if *prop == PropName::Text
            && let Value::Str(label) = value
        {
            handle.borrow_mut().set_label(tree, label);
        }
    }
    let action = node.props.iter().find_map(|(prop, value)| {
        if *prop != PropName::OnClick {
            return None;
        }
        let Value::Action(name) = value else {
            return None;
        };
        actions
            .get(name)
            .cloned()
            .map(|action| Box::new(move || action.invoke()) as Box<dyn FnMut()>)
    });
    handle.borrow_mut().set_on_activate(action);
    let (background, color, radius, font_size) = button_style(node);
    handle
        .borrow_mut()
        .set_view_style(tree, background, color, radius, font_size);
}

#[cfg(debug_assertions)]
fn apply_control_props(
    tree: &mut WidgetTree,
    id: WidgetId,
    kind: Kind,
    props: &[(PropName, Option<Value>)],
    _binds: &std::collections::HashMap<String, BindSpec>,
    editors: &std::collections::HashMap<String, EditorHandle>,
    checkboxes: &CheckboxMap,
) -> Result<(), HotError> {
    let key = props_key_for_id(id, tree).unwrap_or_default();
    for (prop, value) in props {
        match (kind, prop, value) {
            (Kind::TextField, PropName::Placeholder, value) => {
                if let Some(EditorHandle::TextField(handle)) = editors.get(&key) {
                    handle
                        .borrow()
                        .set_placeholder(tree, string(value).unwrap_or(""));
                }
            }
            (Kind::TextArea, PropName::Placeholder, value) => {
                if let Some(EditorHandle::TextArea(handle)) = editors.get(&key) {
                    handle
                        .borrow()
                        .set_placeholder(tree, string(value).unwrap_or(""));
                }
            }
            (Kind::Checkbox, PropName::Label, value) => {
                if let Some(handle) = checkboxes.get(&key) {
                    set_descendant_label(tree, handle.borrow().id(), string(value).unwrap_or(""));
                }
            }
            (Kind::Checkbox, PropName::A11yLabel, value) => {
                if let Some(handle) = checkboxes.get(&key) {
                    handle
                        .borrow_mut()
                        .set_accessible_label(string(value).unwrap_or(""));
                }
            }
            (Kind::Checkbox, PropName::CheckColor, value) => {
                if let Some(handle) = checkboxes.get(&key) {
                    let color = value.as_ref().and_then(value_color);
                    handle.borrow_mut().set_check_color(tree, color);
                }
            }
            (Kind::Checkbox, PropName::Color, Some(Value::Color(rgb, alpha)))
            | (Kind::TextField | Kind::TextArea, PropName::Color, Some(Value::Color(rgb, alpha))) =>
            {
                let color = crate::__view::srgb_rgba_from_hex(*rgb, *alpha);
                if kind == Kind::Checkbox {
                    if let Some(handle) = checkboxes.get(&key) {
                        set_descendant_text_color(tree, handle.borrow().id(), color);
                    }
                } else if let Some(EditorHandle::TextField(handle)) = editors.get(&key) {
                    set_descendant_text_color(tree, handle.borrow().id(), color);
                } else if let Some(EditorHandle::TextArea(handle)) = editors.get(&key) {
                    set_descendant_text_color(tree, handle.borrow().id(), color);
                }
            }
            (
                Kind::TextField | Kind::TextArea,
                PropName::Background,
                Some(Value::Color(rgb, alpha)),
            ) => {
                tree.set_paint(
                    id,
                    Paint::Solid {
                        color: crate::__view::srgb_rgba_from_hex(*rgb, *alpha),
                    },
                );
            }
            (Kind::TextField | Kind::TextArea, PropName::Width, value) => {
                crate::__view::set_view_editor_width(
                    tree,
                    id,
                    value.as_ref().map(|_| dimension(value)),
                );
            }
            (Kind::TextField | Kind::TextArea, PropName::Height, value) => {
                let mut style = tree.style(id).clone();
                style.size.height = dimension(value);
                tree.set_style(id, style);
            }
            (Kind::TextField | Kind::TextArea, PropName::Text, Some(Value::Str(text))) => {
                // Lo escribe el código, no el usuario: sin `on_change`.
                if let Some(access) = editors.get(&key).and_then(EditorHandle::access) {
                    let end = text.chars().count();
                    access.restore(tree, Some(text), end, end);
                    access
                        .track()
                        .synced(text, access.revision().unwrap_or_default());
                }
            }
            (Kind::TextField | Kind::TextArea, PropName::Text, Some(Value::Bind(_)))
            | (Kind::Checkbox, PropName::Checked, Some(Value::Bind(_)))
            | (Kind::Checkbox, PropName::OnChange, _)
            | (Kind::Switch, PropName::OnChange, _)
            | (Kind::Slider, PropName::OnChange, _) => {
                return Err(HotError::NeedsRebuild(
                    "cambió bind/action en un control: hay que remontarlo".to_string(),
                ));
            }
            (
                Kind::TextField | Kind::TextArea,
                PropName::Secure | PropName::Sensitive,
                Some(Value::Bool(true)),
            ) => {
                // Quitar la prop no desprotege al editor vivo: la marca dura
                // hasta que el componente o el proceso vuelvan a construirse.
                let editor =
                    LIVE_EDITORS.with(|editors| editors.borrow().get(&(tree.id(), id)).cloned());
                if let Some(editor) = editor {
                    editor.protect(*prop == PropName::Secure);
                }
            }
            (Kind::TextField | Kind::TextArea, PropName::RestoreFocus, value) => {
                let editor =
                    LIVE_EDITORS.with(|editors| editors.borrow().get(&(tree.id(), id)).cloned());
                if let Some(editor) = editor {
                    editor.set_restore_focus(*value != Some(Value::Bool(false)));
                }
            }
            (Kind::TextField | Kind::TextArea, PropName::OnChange, _) => {
                // El callback ya se actualizó en apply_editor_event_handlers.
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn props_key_for_id(id: WidgetId, tree: &WidgetTree) -> Option<String> {
    VIEWS.with(|views| {
        views.borrow().values().find_map(|entry| {
            entry.iter().find_map(|instance| {
                instance.keys.iter().find_map(|(key, value)| {
                    (*value == id && tree.contains(id)).then(|| key.clone())
                })
            })
        })
    })
}

#[cfg(debug_assertions)]
fn set_descendant_label(tree: &mut WidgetTree, root: WidgetId, label: &str) {
    let mut stack = tree.children(root).to_vec();
    while let Some(id) = stack.pop() {
        let mut paint = tree.paint(id).clone();
        if let Paint::Text { content, .. } = &mut paint {
            *content = label.to_owned();
            tree.set_paint(id, paint);
            return;
        }
        stack.extend(tree.children(id).iter().copied());
    }
}

#[cfg(debug_assertions)]
fn set_descendant_text_color(tree: &mut WidgetTree, root: WidgetId, color: [f32; 4]) {
    let mut stack = tree.children(root).to_vec();
    while let Some(id) = stack.pop() {
        let mut paint = tree.paint(id).clone();
        if let Paint::Text {
            color: text_color, ..
        } = &mut paint
        {
            *text_color = color;
            tree.set_paint(id, paint);
        }
        stack.extend_from_slice(tree.children(id));
    }
}

#[cfg(debug_assertions)]
fn string(value: &Option<Value>) -> Option<&str> {
    match value {
        Some(Value::Str(value)) => Some(value),
        _ => None,
    }
}

fn dimension(value: &Option<Value>) -> Dimension {
    match value {
        Some(Value::Num(value)) => Dimension::length(*value as f32),
        Some(Value::Str(value)) if value == "100%" => Dimension::percent(1.0),
        _ => Dimension::auto(),
    }
}

#[cfg(debug_assertions)]
fn extent(value: &Value) -> crate::Extent {
    match value {
        Value::Num(value) => (*value as f32).into(),
        Value::Str(value) if value == "100%" => crate::percent(100.0).into(),
        _ => crate::auto().into(),
    }
}

#[cfg(debug_assertions)]
fn set_button_label(tree: &mut WidgetTree, button: WidgetId, label: &str) {
    let Some(&text_id) = tree.children(button).first() else {
        return;
    };
    let mut paint = tree.paint(text_id).clone();
    if let Paint::Text { content, .. } = &mut paint {
        *content = label.to_string();
        tree.set_paint(text_id, paint);
    }
}

/// Monta una plantilla reactiva desde su IR vigente. Solo se usa en debug:
/// release conserva el montaje expandido estáticamente de `view!`.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn mount_flow_ir(ui: &mut crate::UiContext<'_>, node: &ViewNode, env: &FlowEnv) -> WidgetId {
    let mut resolved_node = node.clone();
    resolve_flow_expression_values(&mut resolved_node, None, &env.binds);
    if resolved_node.key.starts_with("__ui_flow_component_root_")
        && let [
            component @ ViewChild::Component {
                name, key, props, ..
            },
        ] = resolved_node.children.as_slice()
    {
        let root = if let Some(resolved_props) = resolve_hot_component_props(props, &env.binds) {
            match mount_registered_flow_component(
                ui,
                Some(env.owner_id),
                name,
                key,
                &resolved_props,
            ) {
                Ok(root) => root,
                Err(error) => {
                    eprintln!("[nui-hot] rebuild: {error} ({})", env.view_id);
                    return mount_hot_error(ui, &error.to_string());
                }
            }
        } else if let Some(component_mount) = env.components.get(key) {
            (component_mount.borrow_mut())(ui, component)
        } else {
            eprintln!(
                "[nui-hot] rebuild: componente raíz de flujo no compilado ({})",
                env.view_id
            );
            return mount_hot_error(ui, "componente raíz de flujo no compilado");
        };
        let scope = ui.scope().clone();
        env.nodes.register(
            env.owner_id,
            FlowNodeSnapshot {
                view_id: env.view_id,
                instance_id: env.instance_id,
                binds: env.binds.clone(),
                editor_refs: env.editor_refs.clone(),
                expression_paths: env.expression_values.keys().cloned().collect(),
                item_expression_accessors: env.item_expression_accessors.clone(),
                item_image_source_accessors: env.item_image_source_accessors.clone(),
                image_sources: env.image_sources.clone(),
                actions: env.actions.clone(),
                flows: env.flows.clone(),
                component_mounts: env.components.clone(),
                scope: scope.clone(),
                row_parent: Some(ui.parent()),
                store: ui.context_store().cloned(),
                template_source: Some(node.clone()),
                resolved_template: Some(resolved_node),
                components: take_flow_component_instances(env.owner_id),
                ..FlowNodeSnapshot::default()
            },
        );
        let nodes = env.nodes.clone();
        let owner_id = env.owner_id;
        scope.on_cleanup(move || nodes.unregister(owner_id));
        return root;
    }
    let mut keys = std::collections::HashMap::new();
    let mut buttons = ButtonMap::new();
    let mut editors = std::collections::HashMap::new();
    let mut checkboxes = CheckboxMap::new();
    let mut sliders = SliderMap::new();
    let mut nested_flows = Vec::new();
    let mut flow_index = 0;
    if let Err(error) = mount_node(
        ui,
        &resolved_node,
        &env.binds,
        &env.actions,
        &env.editor_refs,
        &env.flows,
        &mut flow_index,
        &env.components,
        &std::collections::HashMap::new(),
        Some(env.owner_id),
        &mut nested_flows,
        &mut keys,
        &mut buttons,
        &mut editors,
        &mut checkboxes,
        &mut sliders,
        &env.image_sources,
    ) {
        eprintln!("[nui-hot] no se pudo montar IR de flujo: {error}");
        // Una IR no montable nunca debe derribar la aplicación ni dejar un
        // hueco silencioso: el diagnóstico permanece visible hasta que la
        // vista se recompila o se corrige.
        return mount_hot_error(ui, &error.to_string());
    }
    let tree_id = ui.tree().id();
    let scope = ui.scope().clone();
    name_editors(tree_id, &scope, env.view_id, &editors);
    env.nodes.register(
        env.owner_id,
        FlowNodeSnapshot {
            view_id: env.view_id,
            instance_id: env.instance_id,
            keys: keys.clone(),
            buttons: buttons.clone(),
            editors: editors.clone(),
            checkboxes: checkboxes.clone(),
            sliders: sliders.clone(),
            binds: env.binds.clone(),
            editor_refs: env.editor_refs.clone(),
            expression_paths: env.expression_values.keys().cloned().collect(),
            item_expression_accessors: env.item_expression_accessors.clone(),
            item_image_source_accessors: env.item_image_source_accessors.clone(),
            image_sources: env.image_sources.clone(),
            actions: env.actions.clone(),
            flows: env.flows.clone(),
            component_mounts: env.components.clone(),
            scope: scope.clone(),
            row_parent: Some(ui.parent()),
            store: ui.context_store().cloned(),
            template_source: Some(node.clone()),
            resolved_template: Some(resolved_node),
            components: take_flow_component_instances(env.owner_id),
            nested_flows,
        },
    );
    let nodes = env.nodes.clone();
    let owner_id = env.owner_id;
    scope.on_cleanup(move || nodes.unregister(owner_id));
    for (key, id) in &keys {
        register_dynamic_node(
            env.view_id,
            env.instance_id,
            key,
            ui.tree_mut(),
            tree_id,
            *id,
            &scope,
        );
    }
    for button in buttons.values() {
        register_dynamic_button(
            env.view_id,
            env.instance_id,
            keys.iter()
                .find_map(|(key, id)| (*id == button.borrow().id()).then_some(key.as_str()))
                .unwrap_or(""),
            ui.tree_mut(),
            button.clone(),
            &scope,
        );
    }
    fn styles(
        ui: &mut crate::UiContext<'_>,
        node: &ViewNode,
        keys: &std::collections::HashMap<String, WidgetId>,
        scope: &Scope,
    ) {
        if let Some(id) = keys.get(&node.key).copied() {
            crate::hot::mount_common_style(ui.tree_mut(), id, node.kind, &node.props, scope);
        }
        for child in &node.children {
            if let ViewChild::Node(child) = child {
                styles(ui, child, keys, scope);
            }
        }
    }
    let root = keys[&node.key];
    styles(ui, node, &keys, &scope);
    root
}

/// Fallback de debug visible cuando una plantilla hot/IR no se puede montar.
///
/// El release nunca interpreta la IR y conserva la expansión compilada; en
/// debug una limitación de montaje no debe convertirse en una región vacía
/// que parezca un escaneo sin resultados.
#[cfg(debug_assertions)]
fn mount_hot_error(ui: &mut crate::UiContext<'_>, message: &str) -> WidgetId {
    let label = format!("Error de vista (debug): {message}");
    ui.column()
        .padding(10.0)
        .background([0.34, 0.04, 0.07, 0.96])
        .children(|ui| {
            let _ = ui
                .text(label)
                .font_size(13.0)
                .color([1.0, 0.93, 0.94, 1.0])
                .mount();
        })
        .id()
}

#[cfg(debug_assertions)]
#[allow(clippy::too_many_arguments, clippy::only_used_in_recursion)]
fn mount_node(
    ui: &mut crate::UiContext<'_>,
    node: &ViewNode,
    binds: &std::collections::HashMap<String, BindSpec>,
    actions: &std::collections::HashMap<String, ActionFn>,
    editor_refs: &std::collections::HashMap<String, crate::focus::EditorRef>,
    flows: &std::collections::HashMap<String, FlowMount>,
    flow_index: &mut usize,
    components: &std::collections::HashMap<String, ComponentMount>,
    mounted: &std::collections::HashMap<String, WidgetId>,
    flow_owner: Option<u64>,
    nested_flows: &mut Vec<NestedFlowInstance>,
    keys: &mut std::collections::HashMap<String, WidgetId>,
    buttons: &mut ButtonMap,
    editors: &mut std::collections::HashMap<String, EditorHandle>,
    checkboxes: &mut CheckboxMap,
    sliders: &mut SliderMap,
    image_sources: &std::collections::HashMap<String, crate::ImageSource>,
) -> Result<(), HotError> {
    if !matches!(node.kind, Kind::Column | Kind::Row | Kind::Scroll)
        && let Some(id) = keys.get(&node.key)
        && ui.tree().contains(*id)
    {
        return Ok(());
    }
    match node.kind {
        Kind::Column | Kind::Row | Kind::Scroll => {
            let direction = node
                .props
                .iter()
                .find_map(|(prop, value)| {
                    (*prop == PropName::Direction).then_some(match value {
                        Value::Str(direction) => direction.as_str(),
                        _ => "vertical",
                    })
                })
                .unwrap_or("vertical");
            let mut builder = if node.kind == Kind::Column
                || (node.kind == Kind::Scroll && direction != "horizontal")
            {
                ui.column()
            } else {
                ui.row()
            };
            if node.kind == Kind::Scroll {
                builder = builder.scroll_policy(if direction == "horizontal" {
                    engine::tree::ScrollPolicy::HORIZONTAL
                } else {
                    engine::tree::ScrollPolicy::VERTICAL
                });
            }
            for (prop, value) in &node.props {
                builder = match (prop, value) {
                    (PropName::Padding, Value::Num(number)) => builder.padding(*number as f32),
                    (PropName::Gap, Value::Num(number)) => builder.gap(*number as f32),
                    (PropName::Radius, Value::Num(number)) => builder.radius(*number as f32),
                    (PropName::Background, Value::Color(rgb, alpha)) => {
                        builder.background(crate::__view::srgb_rgba_from_hex(*rgb, *alpha))
                    }
                    (PropName::Width, value) => builder.width(extent(value)),
                    (PropName::Height, value) => builder.height(extent(value)),
                    (PropName::Direction, _) => builder,
                    (PropName::OnClick, Value::Action(name))
                        if matches!(node.kind, Kind::Column | Kind::Row) =>
                    {
                        let action = actions.get(name).cloned().ok_or_else(|| {
                            HotError::NeedsRebuild(format!("action no registrada: {name}"))
                        })?;
                        builder.on_click(Box::new(move |_tree, _id| action.invoke()))
                    }
                    (PropName::Align, Value::Str(value)) => {
                        builder.align_items(match value.as_str() {
                            "start" => AlignItems::FLEX_START,
                            "center" => AlignItems::CENTER,
                            "end" => AlignItems::FLEX_END,
                            _ => AlignItems::STRETCH,
                        })
                    }
                    (PropName::Justify, Value::Str(value)) => {
                        builder.justify_content(match value.as_str() {
                            "center" => JustifyContent::CENTER,
                            "end" => JustifyContent::FLEX_END,
                            "between" => JustifyContent::SPACE_BETWEEN,
                            _ => JustifyContent::FLEX_START,
                        })
                    }
                    (PropName::Restore, Value::Bool(_)) if node.kind == Kind::Scroll => builder,
                    (prop, _) if is_common_style_prop(*prop) => builder,
                    _ => {
                        return Err(HotError::NeedsRebuild(format!(
                            "prop inesperada en {} ({:?})",
                            node.kind.as_str(),
                            node.key
                        )));
                    }
                };
            }
            let id = if let Some(id) = keys.get(&node.key).copied() {
                if !ui.tree().contains(id) {
                    return Err(HotError::NeedsRebuild(format!(
                        "el nodo retenido {:?} ya no vive",
                        node.key
                    )));
                }
                id
            } else {
                let handle = builder.mount();
                if !handle.alive(ui.tree()) {
                    return Err(HotError::NeedsRebuild(format!(
                        "no se pudo montar el contenedor {:?}",
                        node.key
                    )));
                }
                let id = handle.id();
                keys.insert(node.key.clone(), id);
                // Un contenedor retenido conserva su registro; uno nuevo se
                // registra como lo haría `view!` compilado.
                if node.restores_scroll() {
                    crate::restore::__view_scroll(ui, &node.key, id);
                }
                id
            };
            ui.with_parent(id, |child_ui| {
                let mut expected_children = Vec::new();
                for child in &node.children {
                    match child {
                        ViewChild::Node(child) => mount_node(
                            child_ui,
                            child,
                            binds,
                            actions,
                            editor_refs,
                            flows,
                            flow_index,
                            components,
                            mounted,
                            flow_owner,
                            nested_flows,
                            &mut *keys,
                            buttons,
                            editors,
                            checkboxes,
                            sliders,
                            image_sources,
                        )?,
                        ViewChild::If(_) | ViewChild::For(_) => {
                            let child_path = flow_index.to_string();
                            *flow_index += 1;
                            let widget = if let Some(existing) =
                                nested_flows.iter().find(|flow| flow.path == child_path)
                            {
                                existing.widget
                            } else {
                                let mount = flows.get(&child_path).ok_or_else(|| {
                                    HotError::NeedsRebuild(format!(
                                        "flujo anidado {child_path} no compilado"
                                    ))
                                })?;
                                let (widget, handle) = (mount.borrow_mut())(child_ui, child);
                                nested_flows.push(NestedFlowInstance {
                                    path: child_path,
                                    widget,
                                    handle,
                                });
                                widget
                            };
                            expected_children.extend(flow_group(child_ui.tree(), widget));
                        }
                        component @ ViewChild::Component {
                            key, name, props, ..
                        } => {
                            if let Some(root) = mounted.get(key).copied() {
                                expected_children.push(root);
                                continue;
                            }
                            // Fuera de un flujo, los monta quien lleva la
                            // cuenta de las instancias de la vista.
                            if flow_owner.is_none() {
                                continue;
                            }
                            let child_path = key.clone();
                            let resolved_props = resolve_hot_component_props(props, binds);
                            let widget = if let Some(resolved_props) = resolved_props {
                                mount_registered_flow_component(
                                    child_ui,
                                    flow_owner,
                                    name,
                                    &child_path,
                                    &resolved_props,
                                )?
                            } else if let Some(mount) = components.get(&child_path) {
                                (mount.borrow_mut())(child_ui, component)
                            } else {
                                mount_registered_flow_component(
                                    child_ui,
                                    flow_owner,
                                    name,
                                    &child_path,
                                    props,
                                )?
                            };
                            expected_children.push(widget);
                        }
                    }
                    if let ViewChild::Node(child) = child
                        && let Some(id) = keys.get(&child.key).copied()
                    {
                        expected_children.push(id);
                    }
                }
                // Lo que ya colgaba y no se ha montado aquí (componentes, flujos,
                // widgets ajenos) sigue: `Siblings::arrange` lo ordena. Soltarlo
                // un instante bastaría para perder el foco.
                let current = child_ui.tree().children(id);
                expected_children.extend(
                    (current.iter().copied())
                        .filter(|child| !expected_children.contains(child))
                        .collect::<Vec<_>>(),
                );
                if expected_children
                    .iter()
                    .all(|child| child_ui.tree().contains(*child))
                    && child_ui.tree().children(id) != expected_children
                {
                    child_ui.tree_mut().set_children(id, &expected_children);
                }
                Ok(())
            })
            .map_err(|error| {
                HotError::NeedsRebuild(format!("no se pudo montar bajo {:?}: {error}", node.key))
            })??;
            Ok(())
        }
        Kind::Text => {
            let bind_name = node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::Text, Value::Bind(name)) => Some(name.clone()),
                    _ => None,
                });
            let text = match node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::Text, Value::Str(text)) => Some(text.clone()),
                    (PropName::Text, Value::Bind(name)) => {
                        binds.get(name).map(BindSpec::current_text)
                    }
                    _ => None,
                }) {
                Some(text) => text,
                None => {
                    return Err(HotError::NeedsRebuild(format!(
                        "falta text válido en {:?}",
                        node.key
                    )));
                }
            };
            let mut builder = ui.text(text);
            for (prop, value) in &node.props {
                match (prop, value) {
                    (PropName::FontSize, Value::Num(number)) => {
                        builder = builder.font_size(*number as f32);
                    }
                    (PropName::Color, Value::Color(rgb, alpha)) => {
                        builder = builder.color(crate::__view::srgb_rgba_from_hex(*rgb, *alpha));
                    }
                    _ => {}
                }
            }
            let handle = builder.mount();
            if !handle.alive(ui.tree()) {
                return Err(HotError::NeedsRebuild(format!(
                    "no se pudo montar el texto {:?}",
                    node.key
                )));
            }
            let id = handle.id();
            if let Some(name) = bind_name
                && let Some(spec) = binds.get(&name)
            {
                (spec.mount)(ui.tree_mut(), id);
            }
            keys.insert(node.key.clone(), id);
            Ok(())
        }
        Kind::Button => {
            let label = node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::Text, Value::Str(text)) => Some(text.clone()),
                    _ => None,
                })
                .ok_or_else(|| {
                    HotError::NeedsRebuild(format!("falta text en el botón {:?}", node.key))
                })?;
            let on_activate =
                match node
                    .props
                    .iter()
                    .find_map(|(prop, value)| match (prop, value) {
                        (PropName::OnClick, Value::Action(name)) => Some(name.clone()),
                        _ => None,
                    }) {
                    Some(name) => {
                        let action = actions.get(&name).cloned().ok_or_else(|| {
                            HotError::NeedsRebuild(format!("action no registrada: {name}"))
                        })?;
                        Some(Box::new(move || action.invoke()) as Box<dyn FnMut()>)
                    }
                    None => None,
                };
            let handle = std::rc::Rc::new(std::cell::RefCell::new(crate::__view::mount_button(
                ui,
                label,
                on_activate,
            )));
            let (background, color, radius, font_size) = button_style(node);
            handle
                .borrow_mut()
                .set_view_style(ui.tree_mut(), background, color, radius, font_size);
            let id = handle.borrow().id();
            if id == WidgetId::dangling() || !ui.tree().contains(id) {
                return Err(HotError::NeedsRebuild(format!(
                    "no se pudo montar el botón {:?}",
                    node.key
                )));
            }
            keys.insert(node.key.clone(), id);
            buttons.insert(node.key.clone(), handle);
            Ok(())
        }
        Kind::TextField | Kind::TextArea => {
            let raw_text = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::Text).then_some(value));
            let initial = match raw_text {
                Some(Value::Str(text)) => text.clone(),
                Some(Value::Bind(name)) => binds
                    .get(name)
                    .map(BindSpec::current_text)
                    .unwrap_or_default(),
                _ => String::new(),
            };
            let placeholder = node
                .props
                .iter()
                .find_map(|(prop, value)| {
                    (*prop == PropName::Placeholder).then_some(match value {
                        Value::Str(v) => v.as_str(),
                        _ => "",
                    })
                })
                .unwrap_or("");
            let width = node.props.iter().find_map(|(prop, value)| {
                (*prop == PropName::Width).then_some(dimension(&Some(value.clone())))
            });
            let height = node.props.iter().find_map(|(prop, value)| {
                (*prop == PropName::Height).then_some(dimension(&Some(value.clone())))
            });
            let editor = if node.kind == Kind::TextField {
                EditorHandle::TextField(std::rc::Rc::new(std::cell::RefCell::new(
                    crate::__view::mount_view_text_field(
                        ui,
                        initial,
                        placeholder,
                        None,
                        width,
                        height,
                        None,
                        None,
                    ),
                )))
            } else {
                EditorHandle::TextArea(std::rc::Rc::new(std::cell::RefCell::new(
                    crate::__view::mount_view_text_area(
                        ui,
                        initial,
                        placeholder,
                        None,
                        width,
                        height,
                        None,
                        None,
                    ),
                )))
            };
            let id = match &editor {
                EditorHandle::TextField(handle) => handle.borrow().id(),
                EditorHandle::TextArea(handle) => handle.borrow().id(),
            };
            if !ui.tree().contains(id) {
                return Err(HotError::NeedsRebuild(format!(
                    "no se pudo montar el editor {:?}",
                    node.key
                )));
            }
            keys.insert(node.key.clone(), id);
            register_live_editor(ui.tree().id(), ui.scope(), editor.clone());
            if node.is_sensitive_editor() {
                editor.protect(node.flag(PropName::Secure));
            }
            if let Some(Value::Bind(name)) = raw_text
                && let Some(spec) = binds.get(name)
            {
                if let Some(signal) = spec.text_signal() {
                    editor.link_signal(signal);
                }
                let mount = spec.mount_editor.as_ref().ok_or_else(|| {
                    HotError::NeedsRebuild(format!(
                        "no hay binding de editor registrado para {name}"
                    ))
                })?;
                mount(ui.tree_mut(), id);
            }
            if node.restores_editor() && !node.restores_focus() {
                editor.set_restore_focus(false);
            }
            // Uno provisional se registra al ocupar el sitio del anterior.
            if !node.key.starts_with(STAGED_KEY) {
                register_view_editor(ui, node, &editor, binds);
            }
            editors.insert(node.key.clone(), editor.clone());
            apply_editor_event_handlers(
                node,
                &[
                    (PropName::OnSubmit, None),
                    (PropName::OnChange, None),
                    (PropName::OnEnter, None),
                    (PropName::OnBackspaceAtStart, None),
                ],
                binds,
                actions,
                editors,
            )?;
            if let Some(Value::EditorRef(name)) = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::EditorRef).then_some(value))
            {
                let reference = editor_refs.get(name).cloned().ok_or_else(|| {
                    HotError::NeedsRebuild(format!("editor_ref no registrado: {name}"))
                })?;
                let scope = ui.scope().clone();
                crate::focus::register_editor_ref(ui.tree_mut(), &scope, reference, editor);
            }
            Ok(())
        }
        Kind::Checkbox => {
            let label = node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::Label, Value::Str(label)) => Some(label.clone()),
                    _ => None,
                })
                .ok_or_else(|| HotError::NeedsRebuild(format!("falta label en {:?}", node.key)))?;
            let accessible_label = node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::A11yLabel, Value::Str(label)) => Some(label.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| label.clone());
            let callback = match node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::OnChange, Value::Action(name)) => Some(name.as_str()),
                    _ => None,
                }) {
                Some(name) => {
                    let action = actions.get(name).cloned().ok_or_else(|| {
                        HotError::NeedsRebuild(format!("action no registrada: {name}"))
                    })?;
                    Some(Box::new(move |_checked: bool| action.invoke()) as Box<dyn FnMut(bool)>)
                }
                None => None,
            };
            let mut handle = if let Some(Value::Bind(name)) = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::Checked).then_some(value))
            {
                let spec = binds
                    .get(name)
                    .ok_or_else(|| HotError::NeedsRebuild(format!("bind no registrado: {name}")))?;
                let mount = spec.mount_checkbox.as_ref().ok_or_else(|| {
                    HotError::NeedsRebuild(format!("bind bool no registrado: {name}"))
                })?;
                mount(ui, label.clone(), callback)
            } else {
                let initial_checked = node
                    .props
                    .iter()
                    .find_map(|(prop, value)| match (prop, value) {
                        (PropName::Checked, Value::Bool(checked)) => Some(*checked),
                        _ => None,
                    })
                    .unwrap_or(false);
                crate::__view::mount_checkbox_local(ui, label.clone(), initial_checked, callback)
            };
            handle.set_accessible_label(accessible_label);
            let id = handle.id();
            if let Some(color) = view_color(node, PropName::Color) {
                crate::__view::set_view_text_color(ui.tree_mut(), id, color);
            }
            if id == WidgetId::dangling() || !ui.tree().contains(id) {
                return Err(HotError::NeedsRebuild(format!(
                    "no se pudo montar el checkbox {:?}",
                    node.key
                )));
            }
            let handle = std::rc::Rc::new(std::cell::RefCell::new(handle));
            keys.insert(node.key.clone(), id);
            checkboxes.insert(node.key.clone(), handle);
            Ok(())
        }
        Kind::Switch => {
            let label = node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::Label, Value::Str(label)) => Some(label.clone()),
                    _ => None,
                })
                .ok_or_else(|| HotError::NeedsRebuild(format!("falta label en {:?}", node.key)))?;
            let callback = match node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::OnChange, Value::Action(name)) => Some(name.as_str()),
                    _ => None,
                }) {
                Some(name) => {
                    let action = actions.get(name).cloned().ok_or_else(|| {
                        HotError::NeedsRebuild(format!("action no registrada: {name}"))
                    })?;
                    Some(Box::new(move |_checked: bool| action.invoke()) as Box<dyn FnMut(bool)>)
                }
                None => None,
            };
            let mut handle = if let Some(Value::Bind(name)) = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::Checked).then_some(value))
            {
                let spec = binds
                    .get(name)
                    .ok_or_else(|| HotError::NeedsRebuild(format!("bind no registrado: {name}")))?;
                let mount = spec.mount_switch.as_ref().ok_or_else(|| {
                    HotError::NeedsRebuild(format!("bind bool no registrado para Switch: {name}"))
                })?;
                mount(ui, label.clone(), callback)
            } else {
                return Err(HotError::NeedsRebuild(format!(
                    "Switch {:?} requiere bind(checked)",
                    node.key
                )));
            };
            if let Some(Value::Str(label)) = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::A11yLabel).then_some(value))
            {
                handle.set_accessible_label(label.clone());
            }
            let id = handle.id();
            if id == WidgetId::dangling() || !ui.tree().contains(id) {
                return Err(HotError::NeedsRebuild(format!(
                    "no se pudo montar el switch {:?}",
                    node.key
                )));
            }
            register_live_switch(
                ui.tree().id(),
                std::rc::Rc::new(std::cell::RefCell::new(handle)),
                ui.scope(),
            );
            keys.insert(node.key.clone(), id);
            Ok(())
        }
        Kind::Slider => {
            let label = node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::A11yLabel, Value::Str(label)) => Some(label.clone()),
                    _ => None,
                })
                .or_else(|| {
                    node.props
                        .iter()
                        .find_map(|(prop, value)| match (prop, value) {
                            (PropName::Label, Value::Str(label)) => Some(label.clone()),
                            _ => None,
                        })
                })
                .ok_or_else(|| HotError::NeedsRebuild(format!("falta label en {:?}", node.key)))?;
            let node_number = |wanted| {
                node.props.iter().find_map(|(prop, value)| {
                    (*prop == wanted)
                        .then_some(value)
                        .and_then(|value| match value {
                            Value::Num(number) => Some(*number as f32),
                            _ => None,
                        })
                })
            };
            let min = node_number(PropName::Min)
                .ok_or_else(|| HotError::NeedsRebuild(format!("falta min en {:?}", node.key)))?;
            let max = node_number(PropName::Max)
                .ok_or_else(|| HotError::NeedsRebuild(format!("falta max en {:?}", node.key)))?;
            let step = node_number(PropName::Step);
            let width = node_number(PropName::Width).unwrap_or(200.0);
            let callback = match node
                .props
                .iter()
                .find_map(|(prop, value)| match (prop, value) {
                    (PropName::OnChange, Value::Action(name)) => Some(name.as_str()),
                    _ => None,
                }) {
                Some(name) => {
                    let action = actions.get(name).cloned().ok_or_else(|| {
                        HotError::NeedsRebuild(format!("action no registrada: {name}"))
                    })?;
                    Some(Box::new(move |_value: f32| action.invoke()) as Box<dyn FnMut(f32)>)
                }
                None => None,
            };
            let value_name = node
                .props
                .iter()
                .find_map(|(prop, value)| {
                    (*prop == PropName::Value)
                        .then_some(value)
                        .and_then(|value| match value {
                            Value::Bind(name) => Some(name.as_str()),
                            _ => None,
                        })
                })
                .ok_or_else(|| {
                    HotError::NeedsRebuild(format!("falta bind(value) en {:?}", node.key))
                })?;
            let spec = binds.get(value_name).ok_or_else(|| {
                HotError::NeedsRebuild(format!("bind no registrado: {value_name}"))
            })?;
            let mount = spec.mount_slider.as_ref().ok_or_else(|| {
                HotError::NeedsRebuild(format!("bind f32 no registrado para Slider: {value_name}"))
            })?;
            let handle = mount(
                ui,
                crate::controls::slider::SliderProps {
                    label,
                    min,
                    max,
                    step,
                    width,
                    value: engine::state::Signal::new(node_number(PropName::Value).unwrap_or(min)),
                    on_change: callback,
                },
            );
            let id = handle.id();
            if id == WidgetId::dangling() || !ui.tree().contains(id) {
                return Err(HotError::NeedsRebuild(format!(
                    "no se pudo montar el slider {:?}",
                    node.key
                )));
            }
            keys.insert(node.key.clone(), id);
            sliders.insert(
                node.key.clone(),
                std::rc::Rc::new(std::cell::RefCell::new(handle)),
            );
            Ok(())
        }
        Kind::Image => {
            let src = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::Src).then_some(value))
                .ok_or_else(|| HotError::NeedsRebuild(format!("Image sin src: {:?}", node.key)))?;
            let source = match src {
                Value::Str(path) => crate::ImageSource::from(path.clone()),
                Value::Expr(_) => image_sources.get(&node.key).cloned().ok_or_else(|| {
                    HotError::NeedsRebuild(format!(
                        "Image.src dinámica sin lector tipado en {:?}",
                        node.key
                    ))
                })?,
                _ => return Err(HotError::NeedsRebuild("src inválido en Image".into())),
            };
            let mut builder = ui.image(source);
            if let Some(width) = node
                .props
                .iter()
                .find_map(|(prop, value)| {
                    (*prop == PropName::Width).then(|| number(&Some(value.clone())))
                })
                .flatten()
            {
                builder = builder.width(width);
            }
            if let Some(height) = node
                .props
                .iter()
                .find_map(|(prop, value)| {
                    (*prop == PropName::Height).then(|| number(&Some(value.clone())))
                })
                .flatten()
            {
                builder = builder.height(height);
            }
            if let Some(radius) = node
                .props
                .iter()
                .find_map(|(prop, value)| {
                    (*prop == PropName::Radius).then(|| number(&Some(value.clone())))
                })
                .flatten()
            {
                builder = builder.radius(radius);
            }
            let fit = node
                .props
                .iter()
                .find_map(|(prop, value)| (*prop == PropName::Fit).then_some(value))
                .and_then(|value| match value {
                    Value::Str(v) => Some(v.as_str()),
                    _ => None,
                })
                .unwrap_or("contain");
            builder = builder.fit(match fit {
                "cover" => crate::Fit::Cover,
                "fill" => crate::Fit::Fill,
                "none" => crate::Fit::None,
                _ => crate::Fit::Contain,
            });
            if let Some(color) = view_color(node, PropName::Placeholder) {
                builder = builder.placeholder(color);
            }
            let handle = std::rc::Rc::new(std::cell::RefCell::new(builder.mount()));
            let id = handle.borrow().id();
            keys.insert(node.key.clone(), id);
            register_live_image(ui.tree().id(), handle, ui.scope());
            Ok(())
        }
    }
}

#[cfg(debug_assertions)]
fn mount_registered_flow_component(
    ui: &mut crate::UiContext<'_>,
    flow_owner: Option<u64>,
    name: &str,
    key: &str,
    props: &[(String, Value)],
) -> Result<WidgetId, HotError> {
    if !props.iter().all(|(_, value)| is_hot_literal(value)) {
        return Err(HotError::NeedsRebuild(format!(
            "los props del componente {name} ({key}) deben ser literales"
        )));
    }
    let (constructor, validate) = component_constructor(name).ok_or_else(|| {
        HotError::NeedsRebuild(format!(
            "no hay constructor compilado para el componente {name} ({key})"
        ))
    })?;
    validate(props).map_err(HotError::NeedsRebuild)?;
    let parent = ui.parent();
    let scope = ui.scope().child_component(key);
    let root = ui
        .with_scope(&scope, |component_ui| {
            let previous = take_rebuilt_signals(&scope, name);
            constructor(component_ui, props, previous.as_deref())
        })
        .map_err(|error| HotError::NeedsRebuild(error.to_string()))?
        .map_err(HotError::NeedsRebuild)?;
    let (root, local_signals, mismatch) = root;
    report_rebuild_mismatch(mismatch);
    let index = ui
        .tree()
        .children(parent)
        .iter()
        .position(|child| *child == root)
        .unwrap_or(0);
    if let Some(owner_id) = flow_owner {
        register_flow_component_instance(
            owner_id,
            ComponentInstance {
                name: name.to_owned(),
                key: key.to_owned(),
                props: props.to_vec(),
                scope,
                root,
                parent,
                index,
                local_signals,
            },
        );
    }
    Ok(root)
}

#[cfg(debug_assertions)]
fn is_common_style_prop(prop: PropName) -> bool {
    prop.is_common_view_prop()
}

#[cfg(debug_assertions)]
fn view_color(node: &ViewNode, prop: PropName) -> Option<[f32; 4]> {
    node.props.iter().find_map(|(name, value)| {
        (*name == prop)
            .then_some(value)
            .and_then(|value| match value {
                Value::Color(rgb, alpha) => Some(crate::__view::srgb_rgba_from_hex(*rgb, *alpha)),
                _ => None,
            })
    })
}

#[cfg(debug_assertions)]
fn number(value: &Option<Value>) -> Option<f32> {
    match value {
        Some(Value::Num(number)) => Some(*number as f32),
        _ => None,
    }
}

fn uniform_rect(value: f32) -> Rect<LengthPercentage> {
    Rect {
        left: LengthPercentage::length(value),
        top: LengthPercentage::length(value),
        right: LengthPercentage::length(value),
        bottom: LengthPercentage::length(value),
    }
}

fn uniform_rect_auto(value: f32) -> Rect<LengthPercentageAuto> {
    Rect {
        left: LengthPercentageAuto::length(value),
        right: LengthPercentageAuto::length(value),
        top: LengthPercentageAuto::length(value),
        bottom: LengthPercentageAuto::length(value),
    }
}

fn uniform_size(value: f32) -> Size<LengthPercentage> {
    Size {
        width: LengthPercentage::length(value),
        height: LengthPercentage::length(value),
    }
}

#[cfg(all(test, debug_assertions))]
mod hot_error_tests {
    use super::*;

    fn messages(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
        if let Paint::Text { content, .. } = tree.paint(id) {
            out.push(content.clone());
        }
        for child in tree.children(id) {
            messages(tree, *child, out);
        }
    }

    #[test]
    fn resuelve_rutas_include_bytes_a_claves_del_proyecto() {
        assert_eq!(
            asset_key_from_include("/project/demo20", "src/ui.rs", "../assets/icon.png"),
            Some("assets/icon.png".into())
        );
        assert_eq!(
            asset_key_from_include(
                "/workspace/demo20",
                "demo20/src/ui.rs",
                "../assets/icon.png"
            ),
            Some("assets/icon.png".into())
        );
        assert_eq!(
            asset_key_from_include(
                "/project/demo20",
                "/project/demo20/src/ui.rs",
                "../../outside/icon.png"
            ),
            None
        );
    }

    #[test]
    fn pump_monta_reemplaza_y_limpia_error_sin_registrar_vista() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, engine::taffy::Style::default(), Paint::None);
        let queue = Arc::new(Mutex::new(VecDeque::from([
            Pending {
                session: "test".into(),
                generation: 0,
                baseline: 0,
                kind: PendingKind::Error("primer error".into()),
            },
            Pending {
                session: "test".into(),
                generation: 0,
                baseline: 0,
                kind: PendingKind::Error("error actualizado".into()),
            },
        ])));
        let transport = Transport {
            queue: queue.clone(),
            writer: Arc::new(Mutex::new(None)),
            expected_session: None,
            expected_generation: None,
            baseline: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            views: Mutex::new(std::collections::HashMap::new()),
            assets: Arc::default(),
            turn: std::sync::atomic::AtomicU64::new(0),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            _wake: engine::state::Signal::new(0_u64),
        };
        assert_eq!(pump_with(&mut tree, &transport), 2);
        let mut visible = Vec::new();
        messages(&tree, root, &mut visible);
        assert!(visible.contains(&"Error de hot reload".to_string()));
        assert!(visible.contains(&"error actualizado".to_string()));
        assert!(!visible.contains(&"primer error".to_string()));
        assert!(VIEWS.with(|views| views.borrow().is_empty()));

        queue.lock().unwrap().push_back(Pending {
            session: "test".into(),
            generation: 0,
            baseline: 0,
            kind: PendingKind::Clear,
        });
        pump_with(&mut tree, &transport);
        let mut visible = Vec::new();
        messages(&tree, root, &mut visible);
        assert!(!visible.contains(&"Error de hot reload".to_string()));
    }

    #[test]
    fn asset_hot_actualiza_todas_las_imagenes_vivas_de_la_ruta() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, engine::taffy::Style::default(), Paint::None);
        let tree_id = tree.id();
        let mut scope = Scope::new();
        let mut ui = crate::UiContext::new(&mut tree, &scope, root).unwrap();
        let make_image = |ui: &mut crate::UiContext<'_>, bytes: &'static [u8], path: &str| {
            std::rc::Rc::new(std::cell::RefCell::new(
                ui.image(crate::ImageSource::Asset(bytes))
                    .hot_asset_path(Some(path.into()))
                    .mount(),
            ))
        };
        let first = make_image(&mut ui, b"old-one", "assets/icon.png");
        let second = make_image(&mut ui, b"old-two", "assets/icon.png");
        let other = make_image(&mut ui, b"other", "assets/other.png");
        register_live_image(tree_id, first.clone(), &scope);
        register_live_image(tree_id, second.clone(), &scope);
        register_live_image(tree_id, other.clone(), &scope);
        drop(ui);

        let replacement = b"replacement";
        let hash = ui_view::hot_asset::sha256_hex(replacement);
        assert_eq!(
            apply_hot_asset(&mut tree, "assets/icon.png", &hash, replacement.to_vec()).unwrap(),
            2
        );
        assert_eq!(first.borrow().test_source_bytes(), Some(&replacement[..]));
        assert_eq!(second.borrow().test_source_bytes(), Some(&replacement[..]));
        assert_eq!(other.borrow().test_source_bytes(), Some(&b"other"[..]));

        scope.dismount(&mut tree);
    }
}
