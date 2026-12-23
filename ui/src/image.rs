//! Image widget backed by the engine's CPU texture store.
#![allow(missing_docs)]
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use engine::{
    image::{self, ImageData, ImageError},
    scene::ClipPath,
    state::{BindingHandle, Resource, ResourceState, bind_with_fn},
    taffy::{Dimension, LengthPercentageAuto, Overflow, Point, Position, Rect, Style},
    tree::{Paint, WidgetId, WidgetTree},
};

use crate::{compose::ContainerProps, ui_context::UiContext};

type ImageErrorCallback = Box<dyn FnMut(&ImageError)>;

struct CachedImage {
    key: String,
    resource: Resource<ImageData, ImageError>,
}

#[derive(Clone, Copy)]
struct ImageLayout {
    bounds: [Option<f32>; 2],
    fit: Fit,
}

static IMAGE_CACHE: OnceLock<Mutex<HashMap<String, Weak<CachedImage>>>> = OnceLock::new();
#[cfg(test)]
static IMAGE_DECODE_ADMISSIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn cache_key(source: &ImageSource) -> String {
    match source {
        ImageSource::File(path) => format!("file:{}", path.to_string_lossy()),
        ImageSource::Bytes(bytes) => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut hasher);
            format!("bytes:{:016x}:{}", hasher.finish(), bytes.len())
        }
        ImageSource::Asset(bytes) => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut hasher);
            format!("bytes:{:016x}:{}", hasher.finish(), bytes.len())
        }
    }
}

fn cached_image(source: &ImageSource) -> Arc<CachedImage> {
    let key = cache_key(source);
    let cache = IMAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = cache.get(&key).and_then(Weak::upgrade) {
        return entry;
    }
    let resource = Resource::new();
    let entry = Arc::new(CachedImage {
        key: key.clone(),
        resource,
    });
    #[cfg(test)]
    IMAGE_DECODE_ADMISSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    match source {
        ImageSource::File(path) => {
            let _ = image::load_image_file(&entry.resource, path);
        }
        ImageSource::Bytes(bytes) => {
            let _ = image::load_image_bytes(&entry.resource, Arc::clone(bytes));
        }
        ImageSource::Asset(bytes) => {
            let _ = image::load_image_bytes(&entry.resource, Arc::from(*bytes));
        }
    }
    cache.insert(key, Arc::downgrade(&entry));
    entry
}

/// Imagen que corresponde mostrar: si `nui dev` reemplazó el asset, su versión
/// vigente; si no, la fuente declarada.
fn current_image(source: &ImageSource, _hot_asset_path: Option<&str>) -> Arc<CachedImage> {
    #[cfg(debug_assertions)]
    if let Some(bytes) = _hot_asset_path.and_then(crate::hot::current_asset) {
        return cached_image(&ImageSource::Bytes(bytes));
    }
    cached_image(source)
}

/// Mantiene en la caché una imagen ya decodificada mientras viva el resultado.
/// Quien la pida por sus bytes no la decodifica de nuevo ni muestra el fondo.
#[cfg(debug_assertions)]
pub(crate) struct DecodedImage(#[allow(dead_code)] Arc<CachedImage>);

#[cfg(debug_assertions)]
impl DecodedImage {
    pub(crate) fn new(bytes: &Arc<[u8]>, data: ImageData) -> Self {
        let key = cache_key(&ImageSource::Bytes(Arc::clone(bytes)));
        let mut cache = IMAGE_CACHE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = cache.get(&key).and_then(Weak::upgrade)
            && matches!(entry.resource.snapshot(), ResourceState::Ready(_))
        {
            return Self(entry);
        }
        let resource = Resource::new();
        resource.start();
        resource.resolve(data);
        let entry = Arc::new(CachedImage {
            key: key.clone(),
            resource,
        });
        cache.insert(key, Arc::downgrade(&entry));
        Self(entry)
    }
}

fn apply_image_state(
    tree: &mut WidgetTree,
    widget: WidgetId,
    image_node: WidgetId,
    layout: &Arc<Mutex<ImageLayout>>,
    placeholder: [f32; 4],
    state: &ResourceState<ImageData, ImageError>,
) {
    match state {
        ResourceState::Ready(data) if tree.contains(widget) && tree.contains(image_node) => {
            let layout = *layout.lock().unwrap_or_else(|poison| poison.into_inner());
            let bw = layout.bounds[0]
                .filter(|value| *value > 0.)
                .unwrap_or(data.width as f32);
            let bh = layout.bounds[1]
                .filter(|value| *value > 0.)
                .unwrap_or(data.height as f32);
            let [x, y, width, height] = fit_rect(
                [data.width as f32, data.height as f32],
                [bw, bh],
                layout.fit,
            );
            let mut parent_style = tree.style(widget).clone();
            parent_style.size.width = Dimension::length(bw);
            parent_style.size.height = Dimension::length(bh);
            tree.set_style(widget, parent_style);
            let mut child_style = tree.style(image_node).clone();
            child_style.inset = Rect {
                left: LengthPercentageAuto::length(x),
                top: LengthPercentageAuto::length(y),
                right: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::auto(),
            };
            child_style.size.width = Dimension::length(width);
            child_style.size.height = Dimension::length(height);
            tree.set_style(image_node, child_style);

            // A Ready notification can race with the initial snapshot applied
            // just after subscribing. Replace any existing texture rather
            // than leaking it when the same resource state is applied twice.
            if let Paint::Texture { handle } = *tree.paint(image_node) {
                tree.textures_mut().remove(handle);
            }
            let texture = tree.textures_mut().create();
            tree.textures_mut()
                .upload(texture, data.width, data.height, data.rgba.to_vec());
            tree.set_paint(image_node, Paint::Texture { handle: texture });
        }
        ResourceState::Failed(_) if tree.contains(widget) => {
            if tree.contains(image_node) {
                if let Paint::Texture { handle } = *tree.paint(image_node) {
                    tree.textures_mut().remove(handle);
                }
                tree.set_paint(image_node, Paint::None);
            }
            tree.set_paint(widget, Paint::Solid { color: placeholder });
        }
        _ => {}
    }
}

impl Drop for CachedImage {
    fn drop(&mut self) {
        if let Some(cache) = IMAGE_CACHE.get() {
            let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
            // La clave puede ser ya de otra carga de la misma fuente.
            if cache
                .get(&self.key)
                .is_some_and(|entry| entry.strong_count() == 0)
            {
                cache.remove(&self.key);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ImageSource {
    File(std::path::PathBuf),
    Bytes(Arc<[u8]>),
    /// Embedded assets use the same bytes path: `include_bytes!` is suitable.
    Asset(&'static [u8]),
}
impl From<&str> for ImageSource {
    fn from(value: &str) -> Self {
        Self::File(value.into())
    }
}
impl From<String> for ImageSource {
    fn from(value: String) -> Self {
        Self::File(value.into())
    }
}
impl From<std::path::PathBuf> for ImageSource {
    fn from(value: std::path::PathBuf) -> Self {
        Self::File(value)
    }
}
impl From<Arc<[u8]>> for ImageSource {
    fn from(value: Arc<[u8]>) -> Self {
        Self::Bytes(value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    #[default]
    Contain,
    Cover,
    Fill,
    None,
}

/// Destination rect for fitting an intrinsic image inside a box.
pub fn fit_rect(intrinsic: [f32; 2], bounds: [f32; 2], fit: Fit) -> [f32; 4] {
    let [iw, ih] = intrinsic;
    let [bw, bh] = bounds;
    if iw <= 0. || ih <= 0. || bw <= 0. || bh <= 0. {
        return [0., 0., 0., 0.];
    }
    let scale = match fit {
        Fit::Fill => return [0., 0., bw, bh],
        Fit::None => 1.,
        Fit::Contain => (bw / iw).min(bh / ih),
        Fit::Cover => (bw / iw).max(bh / ih),
    };
    let (w, h) = (iw * scale, ih * scale);
    [(bw - w) * 0.5, (bh - h) * 0.5, w, h]
}

pub struct ImageBuilder<'a, 't> {
    ui: &'a mut UiContext<'t>,
    source: ImageSource,
    #[cfg(debug_assertions)]
    hot_asset_path: Option<String>,
    width: Option<f32>,
    height: Option<f32>,
    fit: Fit,
    radius: f32,
    placeholder: [f32; 4],
}
impl<'t> UiContext<'t> {
    pub fn image(&mut self, source: impl Into<ImageSource>) -> ImageBuilder<'_, 't> {
        ImageBuilder {
            ui: self,
            source: source.into(),
            #[cfg(debug_assertions)]
            hot_asset_path: None,
            width: None,
            height: None,
            fit: Fit::Contain,
            radius: 0.,
            placeholder: [0.88, 0.89, 0.91, 1.],
        }
    }
}
impl<'a, 't> ImageBuilder<'a, 't> {
    /// Asocia un asset de `assets/` con su ruta lógica para `nui dev`.
    ///
    /// La asociación solo se retiene en debug. La macro `view!` la completa
    /// automáticamente para rutas literales y `include_bytes!`.
    #[doc(hidden)]
    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    pub fn hot_asset_path(mut self, path: Option<String>) -> Self {
        #[cfg(debug_assertions)]
        {
            self.hot_asset_path = path;
        }
        #[cfg(not(debug_assertions))]
        let _ = path;
        self
    }

    pub fn width(mut self, value: f32) -> Self {
        self.width = Some(value);
        self
    }
    pub fn height(mut self, value: f32) -> Self {
        self.height = Some(value);
        self
    }
    pub fn fit(mut self, value: Fit) -> Self {
        self.fit = value;
        self
    }
    pub fn radius(mut self, value: f32) -> Self {
        self.radius = if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        };
        self
    }
    pub fn placeholder(mut self, color: [f32; 4]) -> Self {
        self.placeholder = color;
        self
    }
    pub fn mount(self) -> ImageHandle {
        let Self {
            ui,
            source,
            #[cfg(debug_assertions)]
            hot_asset_path,
            width,
            height,
            fit,
            radius,
            placeholder,
        } = self;
        #[cfg(debug_assertions)]
        let hot_asset_path = hot_asset_path.or_else(|| source_asset_path(&source));
        let mut style = Style {
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        if let Some(w) = width {
            style.size.width = Dimension::length(w);
        }
        if let Some(h) = height {
            style.size.height = Dimension::length(h);
        }
        let mut props = ContainerProps::new(style);
        props.paint = Paint::Solid { color: placeholder };
        let Ok(node) = ui.try_mount_container(props) else {
            return ImageHandle::dead();
        };
        if radius > 0. {
            ui.tree_mut().set_corner_radius(node.id(), radius);
            ui.tree_mut().set_clip_path(
                node.id(),
                Some(ClipPath::Inset {
                    insets: [0.0; 4],
                    radius,
                }),
            );
        }
        #[cfg(debug_assertions)]
        let cached = current_image(&source, hot_asset_path.as_deref());
        #[cfg(not(debug_assertions))]
        let cached = current_image(&source, None);
        // Mantener la textura a resolución intrínseca; el motor escala y
        // recorta el hijo durante el render. El `clip-path` del padre aplica
        // el mismo radio tanto a la textura como al placeholder.
        let image_node = ui.tree_mut().create_widget(
            Some(node.id()),
            Style {
                position: Position::Absolute,
                ..Style::default()
            },
            Paint::None,
        );
        let mut handle = ImageHandle {
            node: node.id(),
            image_node,
            cached,
            binding: None,
            bounds: [width, height],
            source,
            #[cfg(debug_assertions)]
            hot_asset_path,
            fit,
            layout: Arc::new(Mutex::new(ImageLayout {
                bounds: [width, height],
                fit,
            })),
            placeholder,
            on_error: None,
            applied: false,
        };
        let target = handle.node;
        let placeholder_error = handle.placeholder;
        let layout = Arc::clone(&handle.layout);
        let cached_for_node = Arc::clone(&handle.cached);
        let resource_state = handle.cached.resource.state();
        handle.binding = Some(bind_with_fn(
            ui.tree_mut(),
            target,
            resource_state,
            move |tree, widget, state| {
                let _keep_cache_alive = &cached_for_node;
                apply_image_state(tree, widget, image_node, &layout, placeholder_error, state);
            },
        ));
        let latest = handle.cached.resource.snapshot();
        apply_image_state(
            ui.tree_mut(),
            target,
            image_node,
            &handle.layout,
            placeholder_error,
            &latest,
        );
        handle
    }
}

pub struct ImageHandle {
    node: WidgetId,
    image_node: WidgetId,
    source: ImageSource,
    #[cfg(debug_assertions)]
    hot_asset_path: Option<String>,
    cached: Arc<CachedImage>,
    binding: Option<BindingHandle>,
    bounds: [Option<f32>; 2],
    fit: Fit,
    layout: Arc<Mutex<ImageLayout>>,
    placeholder: [f32; 4],
    on_error: Option<ImageErrorCallback>,
    applied: bool,
}
impl ImageHandle {
    fn dead() -> Self {
        Self {
            node: WidgetId::dangling(),
            image_node: WidgetId::dangling(),
            source: ImageSource::Bytes(Arc::from([])),
            #[cfg(debug_assertions)]
            hot_asset_path: None,
            cached: cached_image(&ImageSource::Bytes(Arc::from([]))),
            binding: None,
            bounds: [None, None],
            fit: Fit::Contain,
            layout: Arc::new(Mutex::new(ImageLayout {
                bounds: [None, None],
                fit: Fit::Contain,
            })),
            placeholder: [0.; 4],
            on_error: None,
            applied: false,
        }
    }
    pub fn set_source(&mut self, tree: &mut WidgetTree, source: impl Into<ImageSource>) {
        self.source = source.into();
        // Una fuente nueva no hereda el asset de la anterior: un reemplazo en
        // caliente de aquel no debe alcanzarla.
        #[cfg(debug_assertions)]
        {
            self.hot_asset_path = source_asset_path(&self.source);
        }
        self.reload(tree);
    }

    /// Vuelve a pedir la imagen de la fuente vigente.
    fn reload(&mut self, tree: &mut WidgetTree) {
        if let Some(binding) = self.binding.take() {
            binding.cancel();
        }
        #[cfg(debug_assertions)]
        let cached = current_image(&self.source, self.hot_asset_path.as_deref());
        #[cfg(not(debug_assertions))]
        let cached = current_image(&self.source, None);
        self.cached = cached;
        self.applied = false;
        if tree.contains(self.node) {
            tree.set_paint(
                self.node,
                Paint::Solid {
                    color: self.placeholder,
                },
            );
            if tree.contains(self.image_node) {
                if let Paint::Texture { handle } = *tree.paint(self.image_node) {
                    tree.textures_mut().remove(handle);
                }
                tree.set_paint(self.image_node, Paint::None);
            }
            let target = self.node;
            let image_node = self.image_node;
            let placeholder_color = self.placeholder;
            let layout = Arc::clone(&self.layout);
            let cached_for_node = Arc::clone(&self.cached);
            let resource_state = self.cached.resource.state();
            self.binding = Some(bind_with_fn(
                tree,
                target,
                resource_state,
                move |tree, widget, state| {
                    let _keep_cache_alive = &cached_for_node;
                    apply_image_state(tree, widget, image_node, &layout, placeholder_color, state);
                },
            ));
            let latest = self.cached.resource.snapshot();
            apply_image_state(
                tree,
                target,
                image_node,
                &self.layout,
                placeholder_color,
                &latest,
            );
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn matches_hot_asset(&self, path: &str) -> bool {
        self.hot_asset_path.as_deref() == Some(path)
    }

    #[cfg(debug_assertions)]
    pub(crate) fn replace_hot_asset(&mut self, tree: &mut WidgetTree, bytes: Arc<[u8]>) {
        let source = ImageSource::Bytes(bytes);
        // Un reenvío de la misma versión no vuelve a cargar nada.
        if self.source == source {
            return;
        }
        self.source = source;
        self.reload(tree);
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn test_source_bytes(&self) -> Option<&[u8]> {
        match &self.source {
            ImageSource::Bytes(bytes) => Some(bytes),
            ImageSource::Asset(bytes) => Some(bytes),
            _ => None,
        }
    }
    pub fn set_fit(&mut self, tree: &mut WidgetTree, fit: Fit) {
        if self.fit != fit {
            self.fit = fit;
            self.layout
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .fit = fit;
            self.apply_ready_layout(tree);
        }
    }

    /// Actualiza el recorte redondeado de la imagen y su placeholder.
    pub fn set_radius(&mut self, tree: &mut WidgetTree, radius: f32) {
        let radius = if radius.is_finite() {
            radius.max(0.0)
        } else {
            0.0
        };
        if !tree.contains(self.node) {
            return;
        }
        tree.set_corner_radius(self.node, radius);
        tree.set_clip_path(
            self.node,
            (radius > 0.0).then_some(ClipPath::Inset {
                insets: [0.0; 4],
                radius,
            }),
        );
    }
    pub fn set_bounds(&mut self, tree: &mut WidgetTree, width: Option<f32>, height: Option<f32>) {
        if self.bounds != [width, height] {
            self.bounds = [width, height];
            self.layout
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .bounds = [width, height];
            self.apply_ready_layout(tree);
        }
    }
    /// Re-encaja la textura ya cargada sin reiniciar el recurso ni reemplazar
    /// el Paint del nodo de imagen. `set_fit`/`set_bounds` son cambios de
    /// presentación, no cambios de fuente.
    pub(crate) fn apply_ready_layout(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.node) || !tree.contains(self.image_node) {
            return;
        }
        let ResourceState::Ready(data) = self.cached.resource.snapshot() else {
            return;
        };
        if !matches!(tree.paint(self.image_node), Paint::Texture { .. }) {
            return;
        }
        let layout = *self
            .layout
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let width = layout.bounds[0]
            .filter(|value| *value > 0.)
            .unwrap_or(data.width as f32);
        let height = layout.bounds[1]
            .filter(|value| *value > 0.)
            .unwrap_or(data.height as f32);
        let [x, y, width, height] = fit_rect(
            [data.width as f32, data.height as f32],
            [width, height],
            layout.fit,
        );
        let mut child_style = tree.style(self.image_node).clone();
        child_style.inset = Rect {
            left: LengthPercentageAuto::length(x),
            top: LengthPercentageAuto::length(y),
            right: LengthPercentageAuto::auto(),
            bottom: LengthPercentageAuto::auto(),
        };
        child_style.size.width = Dimension::length(width);
        child_style.size.height = Dimension::length(height);
        tree.set_style(self.image_node, child_style);
        let mut parent_style = tree.style(self.node).clone();
        parent_style.size.width = Dimension::length(
            layout.bounds[0]
                .filter(|value| *value > 0.)
                .unwrap_or(data.width as f32),
        );
        parent_style.size.height = Dimension::length(
            layout.bounds[1]
                .filter(|value| *value > 0.)
                .unwrap_or(data.height as f32),
        );
        tree.set_style(self.node, parent_style);
    }
    pub fn set_placeholder(&mut self, tree: &mut WidgetTree, color: [f32; 4]) {
        self.placeholder = color;
        if tree.contains(self.node) {
            self.reload(tree);
        }
    }
    pub fn on_error(mut self, callback: impl FnMut(&ImageError) + 'static) -> Self {
        self.on_error = Some(Box::new(callback));
        self
    }
    /// Deprecated: image state is applied by the tree-owned UI binding.
    #[deprecated(note = "images update automatically when drain_ui applies resource bindings")]
    pub fn refresh(&mut self, tree: &mut WidgetTree) {
        let _ = (tree, self);
    }
    pub fn fit(&self) -> Fit {
        self.fit
    }
    pub fn bounds(&self) -> [Option<f32>; 2] {
        self.bounds
    }
    /// Returns the load error once the worker has published a failure.
    pub fn error(&self) -> Option<ImageError> {
        match self.cached.resource.snapshot() {
            ResourceState::Failed(error) => Some(error),
            _ => None,
        }
    }
    pub fn id(&self) -> WidgetId {
        self.node
    }
}

#[cfg(debug_assertions)]
fn source_asset_path(source: &ImageSource) -> Option<String> {
    let ImageSource::File(path) = source else {
        return None;
    };
    crate::hot::asset_key_from_project_path(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scope, UiContext};
    use engine::{
        taffy::Style,
        tree::{Paint, WidgetTree},
    };

    #[test]
    fn fit_rect_variants_are_centered_and_sized() {
        assert_eq!(
            fit_rect([200., 100.], [100., 100.], Fit::Contain),
            [0., 25., 100., 50.]
        );
        assert_eq!(
            fit_rect([200., 100.], [100., 100.], Fit::Cover),
            [-50., 0., 200., 100.]
        );
        assert_eq!(
            fit_rect([200., 100.], [100., 100.], Fit::Fill),
            [0., 0., 100., 100.]
        );
        assert_eq!(
            fit_rect([200., 100.], [100., 100.], Fit::None),
            [-50., 0., 200., 100.]
        );
    }

    #[test]
    fn equal_sources_share_load_and_release_cache_entry() {
        let source = ImageSource::Bytes(Arc::from(&b"cache-dedupe-test"[..]));
        let key = cache_key(&source);
        let first = cached_image(&source);
        let second = cached_image(&source);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(
            IMAGE_CACHE
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .get(&key)
                .unwrap()
                .strong_count(),
            2
        );
        drop(first);
        drop(second);
        assert!(
            !IMAGE_CACHE
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .contains_key(&key)
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn hot_asset_reemplaza_bytes_y_evicta_textura_anterior() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let mut image = ui
            .image(Arc::<[u8]>::from(&b"old-asset"[..]))
            .hot_asset_path(Some("assets/icon.png".into()))
            .mount();
        let old_cache = Arc::clone(&image.cached);
        let old_texture = ui.tree_mut().textures_mut().create();
        ui.tree_mut()
            .textures_mut()
            .upload(old_texture, 1, 1, vec![1, 2, 3, 255]);
        ui.tree_mut().set_paint(
            image.image_node,
            Paint::Texture {
                handle: old_texture,
            },
        );

        image.replace_hot_asset(ui.tree_mut(), Arc::from(&b"new-asset"[..]));

        assert!(!Arc::ptr_eq(&old_cache, &image.cached));
        assert_eq!(image.test_source_bytes(), Some(&b"new-asset"[..]));
        assert_eq!(image.hot_asset_path.as_deref(), Some("assets/icon.png"));
        assert!(ui.tree().textures().get(old_texture).is_none());
        assert!(matches!(ui.tree().paint(image.image_node), Paint::None));
    }

    #[test]
    fn builder_mounts_placeholder_and_ready_texture_without_panicking() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let mut scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
        let mut image = cx
            .image(Arc::<[u8]>::from(&b"bad"[..]))
            .width(20.)
            .height(10.)
            .fit(Fit::Contain)
            .radius(6.0)
            .mount();
        let id = image.id();
        assert!(cx.tree().contains(id));
        assert_eq!(
            cx.tree().style(id).overflow,
            Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            }
        );
        assert_eq!(
            cx.tree().clip_path(id),
            Some(&ClipPath::Inset {
                insets: [0.0; 4],
                radius: 6.0,
            })
        );
        image.set_radius(cx.tree_mut(), 3.0);
        assert_eq!(
            cx.tree().clip_path(id),
            Some(&ClipPath::Inset {
                insets: [0.0; 4],
                radius: 3.0,
            })
        );
        image.set_radius(cx.tree_mut(), 0.0);
        assert_eq!(cx.tree().clip_path(id), None);
        assert!(matches!(cx.tree().paint(id), Paint::Solid { .. }));
        let data = ImageData {
            width: 2,
            height: 1,
            rgba: Arc::from([1, 2, 3, 255, 4, 5, 6, 255]),
        };
        let resource: Resource<ImageData, ImageError> = Resource::new();
        resource.start();
        let binding = bind_with_fn(
            cx.tree_mut(),
            id,
            resource.state(),
            |tree, widget, state| {
                if let ResourceState::Ready(data) = state {
                    let texture = tree.textures_mut().create();
                    tree.textures_mut().upload(
                        texture,
                        data.width,
                        data.height,
                        data.rgba.to_vec(),
                    );
                    tree.set_paint(widget, Paint::Texture { handle: texture });
                }
            },
        );
        assert!(resource.resolve(data));
        let runtime = engine::state::StateRuntime::new();
        engine::state::drain_ui(&runtime, cx.tree_mut());
        let Paint::Texture { handle } = cx.tree().paint(id) else {
            panic!("expected uploaded texture")
        };
        let texture = cx.tree().textures().get(*handle).unwrap();
        assert_eq!((texture.width, texture.height), (2, 1));
        drop(binding);
        image.set_source(cx.tree_mut(), Arc::<[u8]>::from(&b"corrupt"[..]));
        assert!(matches!(cx.tree().paint(id), Paint::Solid { .. }));
        drop(cx);
        scope.dismount(&mut tree);
    }
}
