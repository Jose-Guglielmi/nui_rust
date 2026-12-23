//! Arranque corto de aplicaciones `ui`.
//!
//! ```no_run
//! ui::app::run(ui::app::App::new("Mi app")
//!     .background("#10141E")
//!     .root(|_ui| {}));
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use engine::color::srgb_rgba_from_hex;
use engine::config::AndroidWindowPolicy;
use engine::semantics::SemanticsHandle;
use engine::taffy::{Display, FlexDirection, Style};
use engine::tree::{Paint, WidgetTree};
use engine::{AndroidIntentEvent, AndroidIntentHandler, EngineConfig, EngineError};

use crate::nav::Navigator;
use crate::restore::RestorationRegistry;
use crate::restore::platform::PlatformLink;
use crate::{ContextStore, Scope, UiContext};

type RootView = Box<dyn for<'a> FnOnce(&mut UiContext<'a>)>;
type AppFactory = Box<dyn FnOnce(App) -> App>;

/// Declaración de una aplicación retained.
pub struct App {
    title: String,
    background: [f32; 4],
    safe_area: bool,
    root: Option<RootView>,
    navigator: Option<Navigator>,
    lazy_factory: Option<AppFactory>,
    android_intent: Option<AndroidIntentHandler>,
    restoration: Option<RestorationRegistry>,
}

impl App {
    /// Crea una app con fondo oscuro por defecto.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            background: srgb_rgba_from_hex(0x10_14_1E, 1.0),
            safe_area: true,
            root: None,
            navigator: None,
            lazy_factory: None,
            android_intent: None,
            restoration: None,
        }
    }

    /// Define el color de fondo como `#RRGGBB` o `#RRGGBBAA`.
    #[must_use]
    pub fn background(mut self, color: &str) -> Self {
        self.background = parse_color(color).unwrap_or(self.background);
        self
    }

    /// Define la vista raíz, montada exactamente una vez.
    #[must_use]
    pub fn root(mut self, root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static) -> Self {
        self.root = Some(Box::new(root));
        self
    }

    /// Inyecta un navegador; sus rutas se montan bajo la raíz de la app.
    #[must_use]
    pub fn navigator(mut self, navigator: Navigator) -> Self {
        self.navigator = Some(navigator);
        self
    }

    /// Difiere la creación del contenido hasta `build_ui`, después de preparar
    /// el almacenamiento de la plataforma.
    ///
    /// El título, fondo y política de safe-area de esta declaración se fijan
    /// antes de abrir la ventana. La fábrica recibe esta misma declaración y
    /// debe completarla con la raíz o el navegador de la app.
    ///
    /// ```no_run
    /// ui::app::run(ui::app::App::new("Mi app").lazy(|app| {
    ///     let modelo = crear_modelo();
    ///     app.root(move |ui| {
    ///         let _ = (&ui, &modelo); // Monta aquí la vista de la app.
    ///     })
    /// }));
    /// # fn crear_modelo() -> String { String::from("Hola") }
    /// ```
    #[must_use]
    pub fn lazy(mut self, factory: impl FnOnce(App) -> App + 'static) -> Self {
        self.lazy_factory = Some(Box::new(factory));
        self
    }

    /// Recibe los intents Android de la Activity: el de arranque, los
    /// posteriores (`onNewIntent`) y el restaurado tras la muerte del proceso.
    ///
    /// El handler se registra al terminar de montar la raíz o el navegador y
    /// corre en el hilo de UI, como máximo una vez por evento y en orden. Los
    /// datos vienen de otras apps: validar esquema, host y parámetros antes de
    /// navegar o actualizar estado. En escritorio nunca se invoca. Ver
    /// [`engine::android_intent`].
    ///
    /// ```no_run
    /// use engine::AndroidIntentOrigin;
    /// use ui::nav::Navigator;
    ///
    /// let navigator = Navigator::new();
    /// let for_links = navigator.clone();
    /// let app = ui::app::App::new("Mi app")
    ///     .navigator(navigator)
    ///     .on_android_intent(move |_tree, event| {
    ///         if event.origin() == AndroidIntentOrigin::Restored {
    ///             return;
    ///         }
    ///         if let Some(uri) = event.intent().data() {
    ///             if uri == "miapp://ajustes" {
    ///                 let _ = &for_links; // Navegar a la ruta validada.
    ///             }
    ///         }
    ///     });
    /// # let _ = app;
    /// ```
    #[must_use]
    pub fn on_android_intent(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &AndroidIntentEvent) + 'static,
    ) -> Self {
        self.android_intent = Some(Box::new(handler));
        self
    }

    /// Activa la restauración de estado temporal de la interfaz.
    ///
    /// **Experimental**: por ahora captura y restaura en memoria los valores
    /// que la app registra con [`restore::value`](crate::restore::value). Sin
    /// esta llamada nada cambia. Ver [`crate::restore`].
    ///
    /// Admite una [`Config`](crate::restore::Config) o un
    /// [`RestorationRegistry`] ya creado, que la app conserva para capturar.
    #[must_use]
    pub fn restoration(mut self, registry: impl Into<RestorationRegistry>) -> Self {
        self.restoration = Some(registry.into());
        self
    }

    /// Deja que la app gestione el espacio detrás de las barras Android.
    ///
    /// El valor predeterminado es `true`: el engine aplica safe-area a la
    /// raíz. Con `false`, `config` selecciona `EdgeToEdge`.
    #[must_use]
    pub fn safe_area(mut self, enabled: bool) -> Self {
        self.safe_area = enabled;
        self
    }
}

/// Vacía los guardados pendientes de todas las persistencias activas.
///
/// El runner del engine lo invoca automáticamente al suspender y al salir;
/// esta función queda disponible para apps con ciclo de vida propio.
pub fn flush_persistence() {
    engine::state::persistence::flush_all();
}

/// Produce el [`EngineConfig`] equivalente para Android (`engine::run_android`).
#[must_use]
pub fn config(app: App) -> EngineConfig {
    let App {
        title,
        background,
        safe_area,
        root,
        navigator,
        mut lazy_factory,
        android_intent,
        restoration,
    } = app;
    let generation = Rc::new(Generation::default());
    if let Some(navigator) = &navigator {
        generation.adopt(navigator);
    }
    let build_generation = Rc::clone(&generation);
    let semantics = SemanticsHandle::new();
    let build_semantics = semantics.clone();
    let build_title = title.clone();

    let mut config = EngineConfig {
        title,
        clear_color: background,
        build_ui: Some(Box::new(move |tree: &mut WidgetTree| {
            let mut content = App {
                title: build_title.clone(),
                background,
                safe_area,
                root,
                navigator,
                lazy_factory: None,
                android_intent,
                restoration,
            };
            if let Some(factory) = lazy_factory.take() {
                let resolved = factory(content);
                content = App {
                    title: build_title.clone(),
                    background,
                    safe_area,
                    root: resolved.root,
                    navigator: resolved.navigator,
                    lazy_factory: None,
                    android_intent: resolved.android_intent,
                    restoration: resolved.restoration,
                };
            }
            mount_app(tree, content, &build_generation, &build_semantics);
        })),
        on_frame: Some(Box::new(move |tree, _| run_frame(tree, &generation))),
        ..EngineConfig::default()
    };
    config.semantics = Some(semantics);
    if !safe_area {
        config.android_window_policy = Some(AndroidWindowPolicy::EdgeToEdge);
    }
    crate::hot::install(&mut config);
    config
}

/// Produce una configuración que construye el modelo y la app dentro de
/// `build_ui`, cuando el engine ya preparó el almacenamiento de la plataforma.
///
/// Conservada para compatibilidad con llamadas existentes; como la fábrica se
/// ejecuta después de crear la ventana, esta función usa el título
/// predeterminado `"UI Engine"`. Para declarar el título de la app, usa
/// [`App::lazy`] sobre [`App::new`] y pasa su resultado a [`config`] o [`run`].
#[must_use]
pub fn config_lazy(factory: impl FnOnce() -> App + 'static) -> EngineConfig {
    let generation = Rc::new(Generation::default());
    let build_generation = Rc::clone(&generation);
    let semantics = SemanticsHandle::new();
    let build_semantics = semantics.clone();
    let mut factory = Some(factory);

    let mut config = EngineConfig {
        build_ui: Some(Box::new(move |tree| {
            let app = factory
                .take()
                .expect("la fábrica de app se ejecuta una sola vez")();
            mount_app(tree, app, &build_generation, &build_semantics);
        })),
        on_frame: Some(Box::new(move |tree, _| run_frame(tree, &generation))),
        ..EngineConfig::default()
    };
    config.semantics = Some(semantics);
    crate::hot::install(&mut config);
    config
}

/// Arranca en desktop con la configuración predeterminada de ventana,
/// construyendo la app al entrar en `build_ui`.
///
/// Para declarar el título antes de abrir la ventana, usa
/// [`App::lazy`] junto con [`App::new`] y [`run`].
pub fn run_lazy(factory: impl FnOnce() -> App + 'static) -> Result<(), EngineError> {
    engine::run(config_lazy(factory))
}

/// Una app, desde que se configura hasta que termina.
///
/// La posee la configuración: soltarla termina la app, aunque nunca se haya
/// montado. Lo montado se desmonta con el árbol ([`WidgetTree::on_teardown`]),
/// que la referencia débilmente y puede destruirse antes o después.
#[derive(Default)]
struct Generation {
    navigator: RefCell<Option<Navigator>>,
    restoration: RefCell<Option<RestorationRegistry>>,
    /// Estado que guarda la plataforma, con su confirmación de arranque.
    platform: RefCell<Option<PlatformLink>>,
}

impl Generation {
    /// Hace suyo `navigator`. `false` si ya pertenece a otra app.
    fn adopt(&self, navigator: &Navigator) -> bool {
        if (self.navigator.borrow().as_ref()).is_some_and(|own| own.same(navigator)) {
            return true;
        }
        let claimed = navigator.claim();
        if claimed {
            let previous = self.navigator.replace(Some(navigator.clone()));
            if let Some(previous) = previous {
                previous.close();
            }
        }
        claimed
    }

    /// Cierra la navegación y la restauración. Idempotente; puede correr al
    /// soltar la app, así que no llama a código suyo ni necesita el árbol.
    fn close(&self) {
        // Antes que las páginas: cerrar la app no descarta sus valores
        // pendientes como si cada página se hubiera cerrado a propósito.
        // El handler de guardado solo retiene el registro débilmente; el motor
        // lo suelta al terminar la generación.
        self.platform.take();
        if let Some(registry) = self.restoration.take() {
            registry.close();
        }
        if let Some(navigator) = self.navigator.take() {
            navigator.close();
        }
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.close();
    }
}

/// Trabajo de `ui` en cada frame. Devuelve si hace falta otro.
fn run_frame(tree: &mut WidgetTree, generation: &Generation) -> bool {
    // Sin préstamos abiertos: una página puede cerrar la app.
    let navigator = generation.navigator.borrow().clone();
    let restoration = generation.restoration.borrow().clone();
    if let Some(navigator) = &navigator {
        // Una captura cargada después de montar: su pila entra en esta pasada.
        if let Some(registry) = &restoration {
            navigator.resume_late(registry);
        }
        navigator.process(tree);
    }
    // Después de navegar, para que una página nueva se pinte ya restaurada.
    #[cfg(debug_assertions)]
    crate::hot_state::settle_lists();
    let restoring = restoration
        .as_ref()
        .is_some_and(|registry| registry.settle(tree));
    // Se confirma con un frame ya presentado que mostraba lo restaurado, no
    // solo con un `on_frame`: el motor también lo llama si omitió el render.
    let mut again = false;
    if let Some(registry) = &restoration {
        let mut platform = generation.platform.borrow_mut();
        match platform.as_mut() {
            Some(link) => again = link.frame(registry, restoring),
            None if !restoring => registry.confirm(),
            None => {}
        }
    }
    crate::focus::apply_pending(tree);
    // Pide otro frame solo si la navegación excedió el límite de la pasada
    // (ver `Navigator::process`) o si restaurar dejó trabajo nuevo.
    restoring || again || navigator.is_some_and(|navigator| navigator.has_pending())
}

fn mount_app(
    tree: &mut WidgetTree,
    app: App,
    generation: &Rc<Generation>,
    semantics: &SemanticsHandle,
) {
    let App {
        background,
        root,
        navigator,
        android_intent,
        restoration,
        ..
    } = app;
    let navigator = navigator.filter(|navigator| {
        let own = generation.adopt(navigator);
        if !own {
            eprintln!(
                "[ui] el Navigator ya se usó en otra app; esta arranca sin \
                 navegación: cada app necesita el suyo"
            );
        }
        own
    });
    let store = ContextStore::new();
    let scope = Scope::new();
    // Antes de montar: los scopes hijos heredan la identidad al crearse.
    let restoration = restoration.filter(|registry| registry.attach(&scope));
    generation.restoration.replace(restoration.clone());
    // Antes de montar: la captura de la plataforma ya decide la primera página.
    generation
        .platform
        .replace(restoration.as_ref().map(PlatformLink::start));
    // Antes de correr código de la app: si falla a mitad del montaje, lo que
    // alcanzó a montar también se cierra.
    tree.on_teardown({
        let (generation, mut scope) = (Rc::downgrade(generation), scope.clone());
        // Dueño del contexto mientras haya algo montado: los stores hijos solo
        // lo referencian débilmente y las limpiezas pueden resolverlo.
        let store = store.clone();
        move |tree| {
            if let Some(generation) = generation.upgrade() {
                generation.close();
            }
            match tree {
                Some(tree) => scope.dismount(tree),
                None => scope.abandon(),
            }
            drop(store);
        }
    });
    let root_id = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::Solid { color: background },
    );
    scope
        .own_in(tree, root_id)
        .expect("el scope de app se vincula al árbol raíz");

    store.provide(semantics.clone());
    if let Some(navigator) = navigator.as_ref() {
        store.provide(navigator.clone());
    }
    let mut ui =
        UiContext::new(tree, &scope, root_id).expect("la raíz de app recién creada existe");
    ui.set_context_store(&store);

    if let Some(navigator) = navigator {
        // Antes de montar: una captura durante el montaje ya ve su pila.
        if let Some(registry) = &restoration {
            registry.attach_navigator(&navigator);
        }
        navigator.mount(&mut ui, &scope, restoration.as_ref());
    } else {
        // Sin navegador, una pila cargada no tiene a dónde volver.
        if let Some(registry) = &restoration
            && registry.take_stack().is_some()
        {
            registry.stack_settled(&[], None);
        }
        if let Some(root_view) = root {
            root_view(&mut ui);
        }
    }
    #[cfg(debug_assertions)]
    crate::hot_state::settle_lists();
    if let Some(registry) = &restoration {
        let settling = registry.settle(tree);
        if let Some(link) = generation.platform.borrow_mut().as_mut() {
            link.mounted(registry, settling);
        }
    }
    // Tras montar: el motor entrega los intents pendientes en una vuelta
    // posterior del loop, ya con la UI lista.
    if let Some(handler) = android_intent
        && let Err(err) = engine::set_android_intent_handler(handler)
    {
        eprintln!("[ui] no se pudo registrar el handler de intents: {err}");
    }
}

/// Arranca la app en desktop.
pub fn run(app: App) -> Result<(), EngineError> {
    engine::run(config(app))
}

fn parse_color(color: &str) -> Option<[f32; 4]> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    let (rgb, alpha) = if hex.len() == 8 {
        (value >> 8, (value & 0xff) as f32 / 255.0)
    } else {
        (value, 1.0)
    };
    let mut rgba = srgb_rgba_from_hex(rgb, alpha);
    if hex.len() == 8 {
        rgba[3] = alpha;
    }
    Some(rgba)
}

/// Contenedor que llena la ventana y deja que el engine aplique sus insets
/// (cuando la política Android es `SafeArea`) a su contenido.
pub(crate) fn page_host_style(hidden: bool) -> Style {
    Style {
        display: if hidden { Display::None } else { Display::Flex },
        flex_direction: FlexDirection::Column,
        size: engine::taffy::Size {
            width: engine::taffy::Dimension::percent(1.0),
            height: engine::taffy::Dimension::percent(1.0),
        },
        ..Style::default()
    }
}
