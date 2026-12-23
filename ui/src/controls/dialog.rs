//! `Dialog` — diálogo modal con capa de fondo y panel centrado (v1 honesta).
//!
//! # Qué hace
//!
//! Un [`Dialog`] nace **cerrado** y no toca el árbol. Al abrirlo ([`Dialog::open`])
//! monta, en este orden:
//!
//! ```text
//! layer   (Paint::Solid negro translúcido, absoluto a toda la viewport)
//! └── panel (Paint::Solid superficie, columna, centrado por el layer)
//!     ├── title (Paint::Text)
//!     └── body  (lo que monte la closure `mount_body`; raíz propia del llamador)
//! ```
//!
//! Al cerrar ([`Dialog::close`]) el subárbol completo se **desmonta** (scope de
//! contenido propio, mismo contrato que [`crate::show::Show`]) y el contenido
//! se reconstruye desde cero en la siguiente apertura: **estado fresco**, sin
//! keep-alive.
//!
//! # Overlays
//!
//! `Dialog` NO usa `OverlayHost`: la capa se monta como último hijo de la raíz.
//! Por eso su cierre no desregistra ningún overlay; ese desregistro aplica a
//! `AnchoredMenu` (`sync`/`close`).
//!
//! # Safe area Android (v1)
//!
//! La capa sigue siendo un `Position::Absolute` `inset:0` full-viewport: el
//! scrim y el hit-test modal actual cubren toda la pantalla. Al montar, los
//! insets SISTEMA de la raíz (`WidgetTree::root_system_insets()`) se aplican
//! como **padding de la capa**, de modo que el panel se centra/confina en el
//! rect seguro (barras/cutout) sin mover el scrim ni el padding de usuario. El
//! panel limita su tamaño al content box seguro (`max_size: 100%`).
//!
//! Limitación honesta: no existe un hook de frame por-diálogo en el framework
//! v1 (solo `open`/`close`/handlers del árbol). Si los insets cambian con el
//! diálogo abierto (rotación/resize, o el setup Android llega después del
//! montaje), el dueño debe cerrar y reabrir para re-aplicarlos; esta slice NO
//! promete actualización en vivo. En desktop el getter es cero; en
//! `EdgeToEdge`, el scrim cubre también el área detrás de las barras.
//!
//! El `max_size` confina la CAJA del panel al rect seguro, pero un body más
//! alto que el área segura puede desbordar visualmente panel/área: el motor no
//! aplica clip ni scroll automático a contenedores no scrollables
//! (comportamiento preexistente; el dueño puede montar su propio scroll).
//!
//! # Modalidad v1 (hit-test)
//!
//! La capa de fondo es el ÚLTIMO hijo de la raíz del árbol, así que se pinta al
//! final y el hit-test del engine (recorrido inverso al pintado, ver
//! `engine::input::hit_test`) la elige primero: todo click dentro de la
//! viewport cae en la capa o en su panel, nunca en widgets anteriores. El panel
//! instala un listener de click **no-op** en fase [`ListenerPhase::Component`]
//! para que `click_ancestor_or_self` se detenga en él; un click en el fondo
//! invoca el listener de la capa y, si `close_on_backdrop`, cierra. El cierre
//! por backdrop y el trap de teclado viven en listeners `Component`
//! registrados con [`Scope::own_listener`]: los slots `set_on_click` y
//! `set_on_key` quedan libres para el usuario y ocuparlos no desactiva el
//! diálogo.
//!
//! Limitación honesta: el engine v1 no tiene un flag `pointer_events: none` ni
//! captura de foco a nivel de árbol. La intercepción funciona por **z-order**
//! (la capa está delante y tiene handler), no por una primitiva de modalidad.
//! Si en el futuro la capa no es el último hijo de la raíz, la garantía deja de
//! valer; por eso `open` la crea siempre al final.
//!
//! # Foco v2: trap por `Tab`/`Shift-Tab` con scope
//!
//! El engine ya tiene navegación por `Tab` (`WidgetTree::focus_next` con
//! [`FocusDirection`]) y `Tab`/`Shift-Tab` navegan globalmente por defecto. El
//! panel instala un handler de teclado que **CONSUME** ambos sentidos y mueve
//! el foco con `focus_next(dir, Some(panel))`: el `scope = panel` acota la
//! búsqueda a los enfocables DENTRO del diálogo, que es el *focus trap*. Una
//! tecla que el widget enfocado no consume cae al fallback global del engine,
//! así que consumirlas en el panel es lo que impide que el foco escape.
//!
//! Garantías:
//!
//! 1. **Foco inicial**: al abrir enfoca `initial_focus` si es un descendiente
//!    vivo del diálogo; si no, enfoca el panel.
//! 2. **Trap**: con el foco DENTRO del panel (sea el propio panel o un hijo del
//!    body), `Tab`/`Shift-Tab` se consumen y el foco avanza/retrocede SOLO
//!    entre widgets del panel (con wrap dentro del scope). Nunca aterriza en
//!    la capa ni en widgets externos.
//! 3. **Restauración**: al cerrar devuelve el foco al widget que lo tenía antes
//!    de abrir, SI sigue vivo; si murió, deja el foco en `None` (nunca en un id
//!    obsoleto — contrato B0: `remove` limpia el foco sin blur).
//! 4. **Escape**: handler en el panel. Solo se dispara cuando el foco está en
//!    el panel; si `initial_focus` apunta a un widget del body, ese widget
//!    recibe `Escape` y deberá manejarlo por su cuenta (el ruteo hace
//!    *bubbling* de `Tab`/`Shift-Tab`, pero NO de `Escape`).
//!
//! El trap NO depende de que el foco esté en el panel: `route_key` entrega la
//! tecla al widget enfocado y hace bubbling de `Tab`/`Shift-Tab` por la cadena
//! de ancestros hasta el handler del panel. Aunque el foco viva en un hijo
//! enfocable del body, la navegación sigue acotada al panel. Regresión cubierta
//! por `tab_trap_holds_with_focus_in_body_child` (usa la ruta REAL de teclado,
//! no `invoke_on_key(panel, …)`).
//!
//! Solo los widgets INTERACTIVOS del diálogo son destinos de `Tab`: la capa de
//! fondo y el título son decorativos y nacen con `FocusPolicy::NONE`; el panel
//! se marca enfocable al montar (recibe `Escape`/`Tab` cuando no hay un hijo
//! enfocado).
//!
//! # Tema
//!
//! La firma de [`Dialog::new`] no recibe un `ContextStore`; v1 usa
//! [`Theme::light`] para la superficie del panel y un negro translúcido fijo
//! (`0.42` de alfa) para el backdrop. Cuando el orquestador unifique la vía de
//! tema, este es el punto a cambiar.
//!
//! # Propiedad
//!
//! El [`Dialog`] reserva un subscope del `owner_scope` en CADA apertura (un
//! scope desmontado es terminal). La capa, el panel, el título y el body se
//! registran como owned de ese subscope; el body además se registra aquí aunque
//! la closure ya lo haga (el `remove` duplicado es no-op por el guard
//! `contains` del [`Scope`]). Desmontar `owner_scope` desmonta el diálogo
//! abierto en cascada.
//!
//! Al cerrar, DESPUÉS de desmontar el subscope de contenido y restaurar el
//! foco, el diálogo hace una poda EXPLÍCITA de los registros de subscopes ya
//! desmontados en `owner_scope` ([`Scope::prune_disposed_children`]) para que
//! los ciclos `open`/`close` no acumulen historial en `ScopeStats::children`.
//! Esa poda solo retira registros `disposed`: no desmonta, no ejecuta
//! cleanups, no toca los scopes vivos, no invalida clones externos del
//! subscope retirado y no cambia el orden de desmonte (hijos antes que el
//! padre). Se usa la API ya existente de [`Scope`] (la misma que `Show` y
//! `KeyedList`): el diálogo no añade primitivas, callbacks ni semántica nueva.
//!
//! Límites honestos:
//!
//! * `prune_disposed_children` es una operación sobre TODOS los hijos directos
//!   desmontados del owner, no solo los del diálogo: un `close` puede retirar
//!   también el registro de un subscope ajeno ya desmontado del mismo owner.
//! * El segundo `close` (sin contenido) es no-op y NO poda; un hermano
//!   desmontado después del primer `close` sigue registrado hasta la próxima
//!   poda explícita o el desmonte del owner.
//! * Si `owner_scope` se desmonta con el diálogo abierto, un `close` posterior
//!   es seguro e idempotente y `open` es no-op; pero [`Dialog::layer`],
//!   [`Dialog::panel`] y [`Dialog::body`] pueden devolver ids obsoletos tras
//!   ese desmonte (inconsistencia preexistente: no validan liveness contra el
//!   árbol y este cambio no la altera).
//!
//! # Accesibilidad (semántica declarativa, v1)
//!
//! [`Dialog::describe_semantics`] instala en el [`SemanticStore`] del
//! LLAMADOR, mientras el diálogo está ABIERTO, una [`SemanticInfo`] sobre el
//! PANEL con rol [`SemanticRole::Dialog`] y el título vigente como nombre
//! accesible. Cerrado es no-op (no hay nodo que describir).
//!
//! v1 sin auto-sync: `open`/`close` no escriben el store y no hay API de
//! cambio de título, así que el llamador describe tras `open` y tras cada
//! reapertura (el panel es un `WidgetId` nuevo en cada apertura).

use std::cell::RefCell;
use std::rc::Rc;

use engine::keyboard::{EngineKey, KeyInfo};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore};
use engine::taffy::Style;
use engine::taffy::prelude::{
    AlignItems, FlexDirection, JustifyContent, Position, Rect, Size, auto, length, percent,
};
use engine::tree::{FocusDirection, Paint, WidgetId, WidgetTree};
use engine::unwind::FirstPanic;
use engine::{ListenerId, ListenerPhase};

use crate::scope::{Scope, ensure_tree};
use crate::theme::{Color, Theme};

/// Ancho del panel, px lógicos.
const PANEL_WIDTH: f32 = 360.0;

/// Padding interior del panel, px lógicos.
const PANEL_PADDING: f32 = 16.0;

/// Separación entre el título y el body, px lógicos.
const TITLE_GAP: f32 = 12.0;

/// Alfa del backdrop (negro translúcido).
const BACKDROP_ALPHA: f32 = 0.42;

/// Sanea los insets SISTEMA de la raíz a finitos ≥ 0.
fn sanitize_dialog_insets(insets: [f32; 4]) -> [f32; 4] {
    insets.map(|value| {
        if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        }
    })
}

/// Estilo de la capa modal: **scrim full-viewport** (`inset:0`) y padding de
/// los insets SISTEMA para que su content box sea el rect seguro donde se
/// centra/confina el panel.
///
/// El padding NO cambia el rect de la capa (el scrim y el hit-test modal
/// siguen cubriendo toda la viewport); solo desplaza el área de centrado.
fn dialog_layer_style(insets: [f32; 4]) -> Style {
    let [left, top, right, bottom] = sanitize_dialog_insets(insets);
    Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(0.0),
            right: length(0.0),
            top: length(0.0),
            bottom: length(0.0),
        },
        padding: Rect {
            left: length(left),
            right: length(right),
            top: length(top),
            bottom: length(bottom),
        },
        align_items: AlignItems::CENTER,
        justify_content: JustifyContent::CENTER,
        ..Style::default()
    }
}

/// Estilo del panel: ancho preferido `PANEL_WIDTH` pero confinado al content
/// box seguro de la capa (`max_size: 100%/100%`).
fn dialog_panel_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        align_items: AlignItems::STRETCH,
        size: Size {
            width: length(PANEL_WIDTH),
            height: auto(),
        },
        max_size: Size {
            width: percent(1.0),
            height: percent(1.0),
        },
        padding: Rect {
            left: length(PANEL_PADDING),
            right: length(PANEL_PADDING),
            top: length(PANEL_PADDING),
            bottom: length(PANEL_PADDING),
        },
        ..Style::default()
    }
}

/// Callback que monta el cuerpo del diálogo bajo el panel. Corre UNA vez por
/// apertura; el scope recibido es el dueño del contenido.
type BodyMount = Rc<dyn Fn(&mut WidgetTree, &Scope, WidgetId) -> WidgetId>;

/// Props de un diálogo.
#[derive(Debug, Clone)]
pub struct DialogProps {
    /// Título visible del panel.
    pub title: String,
    /// Si `true`, `Escape` con el panel enfocado cierra el diálogo.
    pub dismiss_on_escape: bool,
    /// Si `true`, un click en la capa de fondo (fuera del panel) cierra.
    pub close_on_backdrop: bool,
    /// Widget, DENTRO del diálogo, a enfocar al abrir. Si no es un
    /// descendiente vivo del diálogo, se enfoca el panel.
    pub initial_focus: Option<WidgetId>,
}

/// Estado de una apertura vigente: ids y scope dueño del subárbol.
struct DialogContent {
    /// Scope de contenido de esta apertura (dueño de layer/panel/título/body).
    scope: Scope,
    /// Capa de fondo full-viewport.
    layer: WidgetId,
    /// Panel centrado (recibe clicks no-op y `Escape`).
    panel: WidgetId,
    /// Raíz del contenido montado por `mount_body`.
    body: WidgetId,
    /// Listeners `Component` del control (click del backdrop/panel y trap de
    /// teclado). Ya están registrados en `scope`, que los libera al desmontar;
    /// se retienen para que los tests verifiquen `has_listener` tras el cierre.
    #[cfg_attr(not(test), allow(dead_code))]
    listeners: Vec<ListenerId>,
}

/// Estado compartido con los handlers del engine.
///
/// Los handlers viven DENTRO del [`WidgetTree`] y no pueden pedir prestado el
/// [`Dialog`]; capturan un clon de este `Rc`. `open`/`close` lo usan a través de
/// funciones libres para no mantener el `RefCell` prestado mientras mutan el
/// árbol.
struct DialogState {
    /// Scope del llamador: fuente de los subscopes de cada apertura.
    owner: Scope,
    /// Props vigentes.
    props: DialogProps,
    /// Contenido montado, o `None` si está cerrado.
    content: Option<DialogContent>,
    /// Foco que tenía el árbol antes de abrir (para restaurar al cerrar).
    previous_focus: Option<WidgetId>,
    /// Callback de cierre, ejecutado fuera del préstamo del estado.
    on_dismiss: Option<DismissCallback>,
}

type DismissCallback = Rc<RefCell<Box<dyn FnMut()>>>;

/// Tipo compartido del estado.
type SharedState = Rc<RefCell<DialogState>>;

/// Diálogo modal retained-mode (contrato completo en la doc del módulo).
pub struct Dialog {
    /// Estado compartido con los handlers.
    state: SharedState,
    /// Constructor del body (se reutiliza en cada apertura: estado fresco).
    mount_body: BodyMount,
}

impl Dialog {
    /// Crea el diálogo CERRADO dentro de `owner_scope`.
    ///
    /// `mount_body` monta el contenido cuando el diálogo se abre y devuelve la
    /// raíz del body; recibe `(tree, scope_de_contenido, panel)` y debe crear
    /// sus nodos bajo `panel` (o registrar en `scope` lo que cree). El scope de
    /// contenido se desmonta al cerrar, así que cada apertura estrena estado.
    ///
    /// `tree` no se usa al construir (el diálogo nace cerrado y no toca el
    /// árbol); se mantiene en la firma para que el montaje y el ciclo de vida
    /// del control sean explícitos en el punto de llamada.
    #[must_use]
    pub fn new<F>(
        owner_scope: &Scope,
        _tree: &mut WidgetTree,
        props: DialogProps,
        mount_body: F,
    ) -> Self
    where
        F: Fn(&mut WidgetTree, &Scope, WidgetId) -> WidgetId + 'static,
    {
        Self {
            state: Rc::new(RefCell::new(DialogState {
                owner: owner_scope.clone(),
                props,
                content: None,
                previous_focus: None,
                on_dismiss: None,
            })),
            mount_body: Rc::new(mount_body),
        }
    }

    /// Abre el diálogo (no-op si ya está abierto o si el `owner_scope` murió).
    ///
    /// Monta capa + panel + título + body, guarda el foco previo y enfoca
    /// `initial_focus` (si es un descendiente vivo del diálogo) o el panel.
    ///
    /// Recuperación 2D (§3): si `is_open()` era lógico pero la capa ya no
    /// estaba en el árbol (borrado externo), primero se ejecuta el cierre
    /// completo ([`Dialog::close`]) y luego la apertura normal. La identidad
    /// del árbol se valida antes de cualquier efecto (árbol ajeno: no-op).
    pub fn open(&mut self, tree: &mut WidgetTree) {
        open_impl(tree, &self.state, &*self.mount_body);
    }

    /// Cierra el diálogo y restaura el foco previo.
    ///
    /// Idempotente: cerrado es no-op. Si el foco previo murió mientras el
    /// diálogo estaba abierto, el foco queda en `None` (nunca en un id
    /// obsoleto).
    ///
    /// Con contenido abierto, tras desmontar el subscope y restaurar el foco,
    /// poda los registros de subscopes desmontados del `owner_scope` (ver
    /// "Propiedad" en la doc del módulo). Un `close` ya cerrado no poda.
    ///
    /// Recuperación 2D (§3): con la capa ya ausente del árbol (borrado
    /// externo) el cierre sigue siendo completo: desmonta el scope de
    /// contenido (listeners, suscripciones, cleanups), restaura el foco previo
    /// SOLO si sigue en el árbol, poda el owner y deja `is_open()` en `false`.
    /// La identidad del árbol se valida antes de estos efectos. No hay
    /// desregistro de overlay: `Dialog` no usa `OverlayHost` (ese desregistro
    /// aplica a `AnchoredMenu`).
    ///
    /// Excepciones de §3 (no cubiertas por la recuperación): handles que el
    /// llamador conserva (consultas `alive=false`), trabajos asíncronos cuyo
    /// interés se canceló pero siguen corriendo, `BindingHandle`s de nodos ya
    /// borrados (inertes) e ids crudos guardados por el llamador.
    pub fn close(&mut self, tree: &mut WidgetTree) {
        close_impl(tree, &self.state);
    }

    /// Registra una notificación cuando una apertura se cierra por Back,
    /// Escape, backdrop o mediante [`Self::close`].
    ///
    /// Se ejecuta en el hilo UI, después de desmontar el contenido y restaurar
    /// el foco. No se invoca cuando el diálogo ya estaba cerrado.
    pub fn set_on_dismiss(&mut self, callback: impl FnMut() + 'static) {
        self.state.borrow_mut().on_dismiss = Some(Rc::new(RefCell::new(Box::new(callback))));
    }

    /// ¿Hay contenido montado y vivo?
    ///
    /// Consulta LÓGICA (2D §3): no recibe el árbol, así que no reconcilia un
    /// borrado externo de la capa. Puede devolver `true` hasta la próxima
    /// operación con árbol ([`Dialog::open`]/[`Dialog::close`]), que ejecuta
    /// la recuperación.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let state = self.state.borrow();
        state
            .content
            .as_ref()
            .is_some_and(|content| content.scope.is_mounted())
    }

    /// Id de la capa de fondo, si está abierto (diagnóstico/tests).
    ///
    /// Consulta LÓGICA (2D §3): no recibe el árbol, así que puede devolver un
    /// id ya ausente hasta la próxima operación con árbol.
    #[must_use]
    pub fn layer(&self) -> Option<WidgetId> {
        self.state
            .borrow()
            .content
            .as_ref()
            .map(|content| content.layer)
    }

    /// Id del panel, si está abierto (diagnóstico/tests; es el widget que
    /// recibe `Escape` cuando no hay `initial_focus`).
    #[must_use]
    pub fn panel(&self) -> Option<WidgetId> {
        self.state
            .borrow()
            .content
            .as_ref()
            .map(|content| content.panel)
    }

    /// Id de la raíz del body montado, si está abierto.
    #[must_use]
    pub fn body(&self) -> Option<WidgetId> {
        self.state
            .borrow()
            .content
            .as_ref()
            .map(|content| content.body)
    }

    /// Instala/actualiza la descripción accesible del diálogo en `store`.
    ///
    /// Solo si está abierto: usa el panel como nodo accesible, con rol
    /// [`SemanticRole::Dialog`] y el título vigente como nombre accesible.
    /// Cerrado es no-op.
    ///
    /// v1 sin auto-sync: `open`/`close` no escriben el store; el llamador
    /// describe tras abrir (ver "Accesibilidad" en la doc del módulo).
    pub fn describe_semantics(&mut self, store: &mut SemanticStore) {
        let (panel, title) = {
            let state = self.state.borrow();
            match &state.content {
                Some(content) if content.scope.is_mounted() => {
                    (content.panel, state.props.title.as_str().to_owned())
                }
                _ => return,
            }
        };
        let info = SemanticInfo::new(SemanticRole::Dialog, title.as_str());
        store.set_semantic(panel, info);
    }
}

/// Montaje de una apertura (ver [`Dialog::open`]).
fn open_impl(
    tree: &mut WidgetTree,
    state: &SharedState,
    mount_body: &dyn Fn(&mut WidgetTree, &Scope, WidgetId) -> WidgetId,
) {
    // Procedencia primero (2D.0 §5.2-5.5): un diálogo de otro árbol no crea
    // subscopes, nodos ni cambia el foco ni el estado lógico.
    let owner = { state.borrow().owner.clone() };
    if !ensure_tree(&owner, tree, "Dialog::open") {
        return;
    }

    // Recuperación 2D §3: el estado lógico dice abierto pero la capa ya no
    // está en el árbol (borrado externo). Se ejecuta primero el cierre
    // completo —dismount del scope de contenido, restauración del foco previo
    // solo si sigue vivo y poda del owner— y después la apertura normal.
    // Con el owner desmontado rige el no-op histórico.
    let layer_absent = {
        let snapshot = state.borrow();
        !snapshot.owner.disposed()
            && snapshot
                .content
                .as_ref()
                .is_some_and(|content| !tree.contains(content.layer))
    };
    if layer_absent {
        close_impl(tree, state);
    }

    // Guardas y copia de props SIN mantener el borrow durante el montaje: el
    // body puede reentrar en el diálogo (p. ej. guardarse su handle) y el
    // `RefCell` no debe estar prestado.
    let (previous_focus, props) = {
        let snapshot = state.borrow();
        if snapshot.content.is_some() || snapshot.owner.disposed() {
            return;
        }
        (tree.focused(), snapshot.props.clone())
    };

    let content_scope = {
        let snapshot = state.borrow();
        snapshot.owner.child()
    };

    // Capa: último hijo de la raíz (z-order + hit-test, ver doc del módulo).
    // Si el árbol no tiene raíz, la capa pasa a serlo (el contrato de la raíz
    // la normaliza a 100%/100%). El padding SISTEMA de la raíz (si hay) se
    // aplica como padding de la capa: el scrim sigue full-viewport y el panel
    // se centra/confina al rect seguro.
    let layer_style = dialog_layer_style(tree.root_system_insets());
    let layer_paint = Paint::Solid {
        color: [0.0, 0.0, 0.0, BACKDROP_ALPHA],
    };
    let host_parent = tree.root();
    let layer = tree.create_widget(host_parent, layer_style, layer_paint);
    let layer = match content_scope.own_in(tree, layer) {
        Ok(owned) => owned,
        Err(error) => {
            debug_assert!(
                false,
                "Dialog::open: own_in(layer) falló tras validar procedencia ({error})"
            );
            if tree.contains(layer) {
                tree.remove(layer);
            }
            return;
        }
    };
    // La capa es decorativa: nace `NONE`, no es destino de `Tab`.

    let theme = Theme::light();
    let mut panel_style = dialog_panel_style();
    let has_title = !props.title.is_empty();
    if !has_title {
        panel_style.padding.top = length(0.0);
    }
    let panel_paint = Paint::Solid {
        color: color_to_rgba(theme.surface),
    };
    let panel = tree.create_widget(Some(layer), panel_style, panel_paint);
    tree.set_corner_radius(panel, theme.radius_medium);
    let panel = match content_scope.own_in(tree, panel) {
        Ok(owned) => owned,
        Err(error) => {
            debug_assert!(
                false,
                "Dialog::open: own_in(panel) falló tras validar procedencia ({error})"
            );
            if tree.contains(layer) {
                tree.remove(layer);
            }
            return;
        }
    };
    // El panel es el destino de foco cuando no hay un hijo enfocado.
    tree.set_focusable(panel, true);

    // Título opcional: un string vacío deja el body como primer contenido del
    // panel (útil para bottom sheets cuyo agarrador debe quedar arriba).
    if has_title {
        let title_style = Style {
            flex_shrink: 0.0,
            margin: Rect {
                left: length(0.0),
                right: length(0.0),
                top: length(0.0),
                bottom: length(TITLE_GAP),
            },
            ..Style::default()
        };
        let title_paint = Paint::Text {
            content: props.title.clone(),
            font_size: theme.font_size,
            color: color_to_rgba(theme.on_surface),
            family: Some(theme.font_family.clone()),
            weight: Some(600.0),
        };
        let title = tree.create_widget(Some(panel), title_style, title_paint);
        match content_scope.own_in(tree, title) {
            Ok(_) => {}
            Err(error) => {
                debug_assert!(
                    false,
                    "Dialog::open: own_in(title) falló tras validar procedencia ({error})"
                );
                if tree.contains(layer) {
                    tree.remove(layer);
                }
                return;
            }
        }
        // El título es decorativo: nace `NONE`, fuera del orden de `Tab`.
    }

    // Body: la closure llama a `create_widget(Some(panel), …)`.
    let body = mount_body(tree, &content_scope, panel);
    let body = match content_scope.own_in(tree, body) {
        Ok(owned) => owned,
        Err(error) => {
            debug_assert!(
                false,
                "Dialog::open: own_in(body) falló tras validar procedencia ({error})"
            );
            if tree.contains(layer) {
                tree.remove(layer);
            }
            return;
        }
    };

    // Comportamientos esenciales como listeners `Component` registrados en el
    // scope de contenido: los slots `set_on_click`/`set_on_key` quedan LIBRES
    // para el usuario sin desactivar el diálogo.
    let mut listeners = Vec::with_capacity(3);

    // Click en el backdrop. El panel conserva su listener no-op para que
    // `click_ancestor_or_self` se detenga en él: un click en el panel no sube
    // hasta la capa y no cierra el diálogo.
    let backdrop_state = Rc::clone(state);
    let listener = tree.add_click_listener_with_phase(
        layer,
        ListenerPhase::Component,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            let close_on_backdrop = backdrop_state.borrow().props.close_on_backdrop;
            if close_on_backdrop {
                close_impl(tree, &backdrop_state);
            }
        }),
    );
    listeners.push(content_scope.own_listener(listener));

    // Back de plataforma se enruta igual que los demás handlers de `ui`,
    // independientemente del foco. Se registra en el scope de esta apertura:
    // cerrar el diálogo retira el handler y restaura el siguiente de la pila.
    let back_state = Rc::clone(state);
    let _ = crate::back::on_back(&content_scope, tree, move |tree| {
        if !back_state.borrow().props.dismiss_on_escape {
            return false;
        }
        close_impl(tree, &back_state);
        true
    });

    let listener = tree.add_click_listener_with_phase(
        panel,
        ListenerPhase::Component,
        Box::new(|_tree: &mut WidgetTree, _id: WidgetId| {}),
    );
    listeners.push(content_scope.own_listener(listener));

    // Escape + trap de `Tab`/`Shift-Tab`. Routing v1: la tecla solo llega al
    // widget con foco; el panel la recibe mientras conserve el foco. `Tab` se
    // CONSUME (con `focus_next` acotado al panel) para que el fallback global
    // del engine no saque el foco del diálogo. `add_key_handler` es Component y
    // consumidor: el mismo `bool` que el slot histórico, sin llegar al slot del
    // usuario cuando el control consume.
    let key_state = Rc::clone(state);
    let listener = tree.add_key_handler(
        panel,
        Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| -> bool {
            let focus_inside = tree
                .focused()
                .is_some_and(|focused| is_within(tree, panel, focused));
            match info.key {
                EngineKey::Escape => {
                    if tree.focused() != Some(panel) {
                        return false;
                    }
                    let dismiss_on_escape = key_state.borrow().props.dismiss_on_escape;
                    if !dismiss_on_escape {
                        return false;
                    }
                    close_impl(tree, &key_state);
                    true
                }
                EngineKey::Tab => {
                    if !focus_inside {
                        return false;
                    }
                    let direction = if info.modifiers.shift {
                        FocusDirection::Backward
                    } else {
                        FocusDirection::Forward
                    };
                    if let Some(next) = tree.focus_next(direction, Some(panel)) {
                        tree.set_focus(Some(next));
                    }
                    // Se consume SIEMPRE: es el trap (el fallback global no
                    // debe ejecutarse aunque no haya siguiente enfocable).
                    true
                }
                _ => false,
            }
        }),
    );
    listeners.push(content_scope.own_listener(listener));

    // Foco inicial: `initial_focus` solo si es un descendiente VIVO del panel;
    // en cualquier otro caso, el panel (para que Escape funcione).
    let target = match props.initial_focus {
        Some(id) if tree.contains(id) && is_within(tree, panel, id) => id,
        _ => panel,
    };
    tree.set_focus(Some(target));

    let mut snapshot = state.borrow_mut();
    snapshot.previous_focus = previous_focus;
    snapshot.content = Some(DialogContent {
        scope: content_scope,
        layer,
        panel,
        body,
        listeners,
    });
}

/// Desmontaje y restauración del foco (ver [`Dialog::close`]).
fn close_impl(tree: &mut WidgetTree, state: &SharedState) {
    // Cerrado es no-op idempotente: no hay estado que tocar ni procedencia que
    // validar (se conserva el comportamiento vigente).
    if state.borrow().content.is_none() {
        return;
    }
    // Procedencia primero: con otro árbol no se desmonta, no se restaura el
    // foco, no se poda ni se cambia el estado lógico.
    let owner = { state.borrow().owner.clone() };
    if !ensure_tree(&owner, tree, "Dialog::close") {
        return;
    }

    // El clon del owner sale del préstamo del `DialogState`: la poda posterior
    // no puede ejecutarse con el `RefCell` del estado prestado (sus operaciones
    // tocan el estado interno del owner y de sus hijos, y podrían reentrar vía
    // `Drop`/cleanups de otro scope).
    let (content, previous_focus, owner, on_dismiss) = {
        let mut snapshot = state.borrow_mut();
        let content = snapshot.content.take();
        let previous_focus = snapshot.previous_focus.take();
        (
            content,
            previous_focus,
            snapshot.owner.clone(),
            snapshot.on_dismiss.clone(),
        )
    };

    let Some(mut content) = content else {
        // Idempotente: cerrado (o ya cerrado por un handler) es no-op. No se
        // poda: un segundo `close` no debe tocar registros ajenos posteriores.
        return;
    };
    // El cierre termina aunque falle una limpieza del contenido: el foco no
    // queda en un id muerto ni la app creyendo que el diálogo sigue abierto.
    let mut panics = FirstPanic::new();
    panics.run(|| content.scope.dismount(tree));

    // B0: si el foco previo murió durante la apertura, `set_focus(Some)` lo
    // ignoraría en silencio, pero el contrato es dejar el foco en `None` —
    // nunca en un id obsoleto.
    panics.run(|| match previous_focus {
        Some(id) if tree.contains(id) => tree.set_focus(Some(id)),
        _ => tree.set_focus(None),
    });

    // Poda SOLO tras el desmonte y la restauración del foco: retira del owner
    // los registros de subscopes ya desmontados (el de esta apertura y, por el
    // contrato de `Scope`, cualquier otro hijo directo `disposed`) para no
    // acumular historial por ciclo. No desmonta ni ejecuta cleanups; los
    // clones externos y los hijos vivos se conservan. `owner` es un clon con
    // la misma identidad que `snapshot.owner`.
    owner.prune_disposed_children();
    if let Some(callback) = on_dismiss {
        panics.run(|| (callback.borrow_mut())());
    }
    panics.resume();
}

/// ¿`id` está dentro del subárbol de `ancestor` (incluido él mismo)?
fn is_within(tree: &WidgetTree, ancestor: WidgetId, mut id: WidgetId) -> bool {
    loop {
        if id == ancestor {
            return true;
        }
        match tree.parent(id) {
            Some(parent) => id = parent,
            None => return false,
        }
    }
}

/// Convierte un [`Color`] del tema a RGBA sRGB `[f32; 4]`.
fn color_to_rgba(color: Color) -> [f32; 4] {
    color.to_array()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use engine::keyboard::{KeyModifiers, route_key};

    use crate::compose::text_paint;

    use super::*;

    /// Widget contenedor de prueba.
    fn node(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
        tree.create_widget(parent, Style::default(), Paint::None)
    }

    /// Props por defecto: escape y backdrop cierran, sin foco inicial.
    fn props() -> DialogProps {
        DialogProps {
            title: String::from("Confirmar"),
            dismiss_on_escape: true,
            close_on_backdrop: true,
            initial_focus: None,
        }
    }

    /// Pulsación neutralizada.
    fn key(key: EngineKey) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers::default(),
        }
    }

    /// Pulsación con Shift.
    fn shift_key(key: EngineKey) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers {
                shift: true,
                ..KeyModifiers::default()
            },
        }
    }

    /// Contenido de un `Paint::Text`; paniquea si es otro paint.
    fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// 1. Abrir monta el cuerpo y enfoca el panel (sin `initial_focus`).
    #[test]
    fn open_mounts_and_focuses() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = Scope::new();

        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = tree.create_widget(
                Some(parent),
                Style::default(),
                text_paint("cuerpo", 14.0, [0.1, 0.1, 0.12, 1.0]),
            );
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        assert!(!dialog.is_open(), "nace cerrado");
        assert!(dialog.panel().is_none());

        dialog.open(&mut tree);

        assert!(dialog.is_open());
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("abierto debe exponer el panel"),
        };
        let body = match dialog.body() {
            Some(id) => id,
            None => panic!("abierto debe exponer el body"),
        };
        assert!(tree.contains(panel) && tree.contains(body));
        assert_eq!(
            tree.focused(),
            Some(panel),
            "sin initial_focus, el panel recibe el foco (y con él, Escape)"
        );
        assert_eq!(text_content(&tree, body), "cuerpo");
        assert!(tree.contains(root), "la raíz existente no se reemplaza");
    }

    /// 2. Cerrar restaura el foco que había antes de abrir.
    #[test]
    fn close_restores_previous_focus() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        tree.set_focusable(external, true);
        tree.set_focus(Some(external));

        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        dialog.open(&mut tree);
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        assert_eq!(tree.focused(), Some(panel));
        assert_ne!(tree.focused(), Some(external), "el diálogo tomó el foco");

        dialog.close(&mut tree);

        assert!(!dialog.is_open());
        assert_eq!(
            tree.focused(),
            Some(external),
            "al cerrar se restaura el foco previo"
        );
        assert!(tree.contains(external));
    }

    /// 3. `Escape` cierra solo si `dismiss_on_escape`; deshabilitado se ignora.
    #[test]
    fn escape_closes_if_enabled() {
        // Habilitado.
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        assert!(
            tree.invoke_on_key(panel, &key(EngineKey::Escape)),
            "Escape se consume y cierra"
        );
        assert!(!dialog.is_open());

        // Deshabilitado.
        let scope2 = Scope::new();
        let disabled = DialogProps {
            title: String::from("No cierra"),
            dismiss_on_escape: false,
            close_on_backdrop: true,
            initial_focus: None,
        };
        let mut dialog2 = Dialog::new(&scope2, &mut tree, disabled, |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });
        dialog2.open(&mut tree);
        let panel2 = match dialog2.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        assert!(
            !tree.invoke_on_key(panel2, &key(EngineKey::Escape)),
            "con dismiss_on_escape=false la tecla no se consume"
        );
        assert!(dialog2.is_open(), "el diálogo sigue abierto");
    }

    /// 4. Reabrir reconstruye el contenido: ids nuevos y estado fresco.
    #[test]
    fn state_resets_between_opens() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = Scope::new();
        let counter = Rc::new(Cell::new(0_u32));
        let mut dialog = Dialog::new(&scope, &mut tree, props(), move |tree, scope, parent| {
            let n = counter.get() + 1;
            counter.set(n);
            let id = tree.create_widget(
                Some(parent),
                Style::default(),
                text_paint(format!("montaje-{n}"), 14.0, [0.1, 0.1, 0.12, 1.0]),
            );
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        dialog.open(&mut tree);
        let first = match dialog.body() {
            Some(id) => id,
            None => panic!("primer montaje sin body"),
        };
        assert_eq!(text_content(&tree, first), "montaje-1");

        dialog.close(&mut tree);
        assert!(!tree.contains(first), "el body salió del árbol");

        dialog.open(&mut tree);
        let second = match dialog.body() {
            Some(id) => id,
            None => panic!("segundo montaje sin body"),
        };
        assert_ne!(first, second, "el remount crea nodos nuevos");
        assert!(!tree.contains(first));
        assert_eq!(
            text_content(&tree, second),
            "montaje-2",
            "estado fresco: el body refleja la SEGUNDA apertura"
        );
        assert!(tree.contains(root));
    }

    /// 5. Si el foco previo muere durante la apertura, el cierre deja el foco
    ///    en `None` o en un widget vivo — nunca en un id obsoleto.
    #[test]
    fn restoration_of_dead_focus_is_valid() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        tree.set_focus(Some(external));

        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        dialog.open(&mut tree);
        tree.remove(external); // el foco previo muere con el diálogo abierto

        dialog.close(&mut tree);

        assert!(!tree.contains(external));
        if let Some(id) = tree.focused() {
            assert!(
                tree.contains(id),
                "el foco restaurado nunca puede ser un id muerto"
            );
        }
        assert!(!dialog.is_open());
        assert!(tree.contains(root));
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (0, 0),
            "cerrar poda el subscope del diálogo aunque el foco previo haya muerto"
        );
    }

    /// 6. `Tab` con foco en el panel se consume y mueve el foco a un widget
    ///    DENTRO del panel: nunca escapa a un enfocable externo.
    #[test]
    fn tab_trapped_inside_dialog() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let outside = node(&mut tree, Some(root));
        let scope = Scope::new();

        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let first = node(tree, Some(parent));
            let _second = node(tree, Some(parent));
            scope
                .own_in(tree, first)
                .expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        assert_eq!(tree.focused(), Some(panel));

        assert!(
            tree.invoke_on_key(panel, &key(EngineKey::Tab)),
            "Tab se consume (trap)"
        );
        let next = match tree.focused() {
            Some(id) => id,
            None => panic!("el trap debe mover el foco"),
        };
        assert!(
            is_within(&tree, panel, next),
            "el foco sigue dentro del panel"
        );
        assert_ne!(next, outside, "el foco no escapa al widget externo");
    }

    /// 7. `Shift-Tab` también queda atrapado: retrocede a un widget DENTRO del
    ///    panel y nunca al exterior.
    #[test]
    fn shift_tab_trapped_too() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let outside = node(&mut tree, Some(root));
        let scope = Scope::new();

        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let first = node(tree, Some(parent));
            let second = node(tree, Some(parent));
            let _ = scope
                .own_in(tree, first)
                .expect("scope del diálogo vinculado");
            scope
                .own_in(tree, second)
                .expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };

        assert!(
            tree.invoke_on_key(panel, &shift_key(EngineKey::Tab)),
            "Shift-Tab se consume (trap)"
        );
        let next = match tree.focused() {
            Some(id) => id,
            None => panic!("el trap debe mover el foco"),
        };
        assert!(
            is_within(&tree, panel, next),
            "Shift-Tab retrocede dentro del panel"
        );
        assert_ne!(next, outside, "el foco no escapa al widget externo");
    }

    /// 8. Regresión del trap por la RUTA REAL de teclado: con el foco en un
    ///    hijo enfocable del body (no en el panel), `Tab`/`Shift-Tab` se
    ///    consumen y el foco NUNCA sale del panel.
    ///
    /// Los tests 6 y 7 invocan `invoke_on_key(panel, …)` directamente y por eso
    /// no detectan un escape: la ruta real parte del widget ENFOCADO. Aquí se
    /// usa `engine::keyboard::route_key`, que entrega la tecla al foco y hace
    /// *bubbling* de `Tab` por los ancestros hasta el handler del panel (ese
    /// bubbling es el contrato del engine que sostiene este trap).
    #[test]
    fn tab_trap_holds_with_focus_in_body_child() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let outside = node(&mut tree, Some(root));
        let scope = Scope::new();
        let child_slot: Rc<Cell<Option<WidgetId>>> = Rc::new(Cell::new(None));
        let slot = Rc::clone(&child_slot);

        let mut dialog = Dialog::new(&scope, &mut tree, props(), move |tree, scope, parent| {
            let child = node(tree, Some(parent));
            tree.set_focusable(child, true);
            slot.set(Some(child));
            scope
                .own_in(tree, child)
                .expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);

        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        let child = match child_slot.get() {
            Some(id) => id,
            None => panic!("el body debió montar un hijo enfocable"),
        };
        assert!(tree.contains(child), "el hijo del body está vivo");

        // El foco aterriza en el hijo del body, exactamente donde `open`
        // aplicaría `initial_focus` justo después del montaje (el id no puede
        // existir al construir las props: lo acuña `mount_body` durante
        // `open`).
        tree.set_focus(Some(child));
        assert_eq!(tree.focused(), Some(child));

        let assert_inside = |tree: &WidgetTree, context: &str| {
            let focused = match tree.focused() {
                Some(id) => id,
                None => panic!("{context}: el trap debe mantener el foco"),
            };
            assert!(
                is_within(tree, panel, focused),
                "{context}: el foco sigue dentro del panel"
            );
            assert_ne!(focused, outside, "{context}: el foco no escapa al externo");
        };

        for step in 0..3 {
            assert!(
                route_key(&mut tree, &key(EngineKey::Tab)),
                "Tab #{step} se consume (trap)"
            );
            assert_inside(&tree, "Tab");
        }
        for step in 0..2 {
            assert!(
                route_key(&mut tree, &shift_key(EngineKey::Tab)),
                "Shift-Tab #{step} se consume (trap)"
            );
            assert_inside(&tree, "Shift-Tab");
        }

        assert!(dialog.is_open(), "navegar atrapado no cierra el diálogo");
    }

    /// 9. Semántica declarativa: abierto describe el PANEL como Dialog con el
    ///    título vigente; cerrado es no-op (v1 sin auto-sync).
    #[test]
    fn dialog_semantics_title_when_open() {
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        dialog.open(&mut tree);
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        let mut store = SemanticStore::default();
        dialog.describe_semantics(&mut store);

        let info = match store.semantic(panel) {
            Some(info) => info,
            None => panic!("describe_semantics debió insertar la info del diálogo"),
        };
        assert!(matches!(info.role, SemanticRole::Dialog), "rol Dialog");
        assert_eq!(info.label, "Confirmar", "el título es el nombre accesible");

        dialog.close(&mut tree);
        let mut closed_store = SemanticStore::default();
        dialog.describe_semantics(&mut closed_store);
        assert!(
            closed_store.semantic(panel).is_none(),
            "cerrado no describe nada (no hay nodo accesible)"
        );
    }

    /// 10. Muchos ciclos `open`/`close` sobre el MISMO diálogo, owner y árbol:
    ///     el owner mantiene exactamente un subscope vivo mientras el diálogo
    ///     está abierto y vuelve a cero tras cada cierre (sin historial), el
    ///     árbol regresa a su baseline, los cleanups corren una vez por ciclo
    ///     y el foco previo se restaura de forma estable.
    #[test]
    fn close_prunes_scope_history_over_many_cycles() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        tree.set_focusable(external, true);
        tree.set_focus(Some(external));

        let scope = Scope::new();
        let cleanups = Rc::new(Cell::new(0_usize));
        let counter = Rc::clone(&cleanups);
        let mut dialog = Dialog::new(&scope, &mut tree, props(), move |tree, content, parent| {
            let counter = Rc::clone(&counter);
            content.on_cleanup(move || counter.set(counter.get() + 1));
            let id = node(tree, Some(parent));
            content
                .own_in(tree, id)
                .expect("scope del diálogo vinculado")
        });

        let baseline = tree.len();
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (0, 0),
            "antes del primer ciclo no hay subscopes de contenido"
        );

        for cycle in 0..100 {
            dialog.open(&mut tree);
            assert!(dialog.is_open(), "ciclo {cycle}: el diálogo queda abierto");
            assert_eq!(
                (scope.stats().children, scope.stats().live_children),
                (1, 1),
                "ciclo {cycle}: un único subscope vivo por apertura"
            );
            assert!(
                tree.len() > baseline,
                "ciclo {cycle}: el diálogo monta nodos"
            );

            dialog.close(&mut tree);
            assert!(!dialog.is_open(), "ciclo {cycle}: el diálogo queda cerrado");
            assert_eq!(
                (scope.stats().children, scope.stats().live_children),
                (0, 0),
                "ciclo {cycle}: la poda no acumula historial de subscopes"
            );
            assert_eq!(
                tree.len(),
                baseline,
                "ciclo {cycle}: el árbol vuelve al baseline tras cerrar"
            );
            assert_eq!(
                tree.focused(),
                Some(external),
                "ciclo {cycle}: se restaura el foco previo"
            );
        }

        assert_eq!(
            cleanups.get(),
            100,
            "un cleanup por apertura, ejecutado exactamente al cerrar"
        );
        assert!(scope.is_mounted(), "la poda no desmonta al owner");
        assert!(tree.contains(root) && tree.contains(external));
    }

    /// 11. El segundo `close` (sin contenido) es no-op y NO poda: un hermano
    ///     del owner desmontado DESPUÉS del primer cierre sigue registrado.
    #[test]
    fn second_close_does_not_prune_later_disposed_siblings() {
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        dialog.open(&mut tree);
        dialog.close(&mut tree);
        assert_eq!(
            scope.stats().children,
            0,
            "el primer close poda el subscope del diálogo"
        );

        // Hermano ajeno desmontado DESPUÉS del primer close.
        let mut sibling = scope.child();
        sibling.dismount(&mut tree);
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (1, 0),
            "el owner retiene el registro del hermano desmontado"
        );

        dialog.close(&mut tree);
        assert!(!dialog.is_open());
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (1, 0),
            "un close sin contenido no poda registros ajenos"
        );

        // Sin poda automática: el registro residual no impide desmontar.
        let mut owner = scope;
        owner.dismount(&mut tree);
    }

    /// 12. Desmontar el owner con el diálogo abierto: el `close` posterior es
    ///     seguro e idempotente (subscope ya desmontado, poda vacía) y `open`
    ///     es no-op, sin crear nodos ni subscopes nuevos.
    #[test]
    fn owner_dismount_with_open_dialog_is_safe() {
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let mut scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });

        dialog.open(&mut tree);
        let layer = match dialog.layer() {
            Some(id) => id,
            None => panic!("layer ausente"),
        };
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };
        let body = match dialog.body() {
            Some(id) => id,
            None => panic!("body ausente"),
        };
        assert!(tree.contains(layer) && tree.contains(panel) && tree.contains(body));

        // El owner muere por fuera: la cascada desmonta capa/panel/body.
        scope.dismount(&mut tree);
        assert!(scope.disposed());
        assert!(!tree.contains(layer) && !tree.contains(panel) && !tree.contains(body));
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (0, 0),
            "el dismount del owner vacía su lista de subscopes"
        );

        // close con el contenido ya desmontado: dismount idempotente + poda
        // sin registros (el owner ya no tiene hijos).
        dialog.close(&mut tree);
        assert!(!dialog.is_open());
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (0, 0)
        );

        // Segundo close y reopen: no-op; no crea nodos ni subscopes.
        dialog.close(&mut tree);
        let before = tree.len();
        dialog.open(&mut tree);
        assert!(!dialog.is_open(), "un owner desmontado no permite reabrir");
        assert_eq!(tree.len(), before, "el reopen no-op no crea nodos");
        assert_eq!(
            (scope.stats().children, scope.stats().live_children),
            (0, 0),
            "el reopen no-op no crea subscopes"
        );
    }

    // ------------------------------------------------------------------
    // 13. Safe area: la capa aplica insets SISTEMA como padding (scrim
    //     full-viewport) y el panel se centra/confina en el rect seguro.
    //     Tests con insets INYECTADOS al helper puro: no se usa el setter
    //     crate-internal del engine.
    // ------------------------------------------------------------------
    #[test]
    fn dialog_layer_style_applies_system_insets_as_padding_only() {
        let style = dialog_layer_style([10.0, 40.0, 30.0, 20.0]);
        assert_eq!(style.position, Position::Absolute);
        assert_eq!(
            style.inset,
            Rect {
                left: length(0.0),
                right: length(0.0),
                top: length(0.0),
                bottom: length(0.0),
            },
            "el scrim sigue anclado a los 4 bordes de la viewport"
        );
        assert_eq!(
            style.padding,
            Rect {
                left: length(10.0),
                right: length(30.0),
                top: length(40.0),
                bottom: length(20.0),
            },
            "los insets sistema se aplican como padding L/T/R/B"
        );
        assert_eq!(style.align_items, AlignItems::CENTER);
        assert_eq!(style.justify_content, JustifyContent::CENTER);

        let zero = dialog_layer_style([0.0; 4]);
        assert_eq!(
            zero.padding,
            Rect::length(0.0),
            "sin insets el padding vuelve a cero (backcompat desktop/EdgeToEdge)"
        );
    }

    #[test]
    fn dialog_panel_centers_in_safe_rect_while_scrim_covers_viewport() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let layer = tree.create_widget(
            Some(root),
            dialog_layer_style([0.0, 40.0, 0.0, 20.0]),
            Paint::Solid {
                color: [0.0, 0.0, 0.0, BACKDROP_ALPHA],
            },
        );
        let mut panel_style = dialog_panel_style();
        panel_style.size = Size {
            width: length(200.0),
            height: length(80.0),
        };
        let panel = tree.create_widget(Some(layer), panel_style, Paint::None);

        assert!(tree.compute_layout(
            root,
            Size {
                width: 300.0,
                height: 200.0
            }
        ));

        assert_eq!(
            crate::overlay::absolute_rect(&tree, layer),
            Some([0.0, 0.0, 300.0, 200.0]),
            "el scrim/paint de la capa sigue full-viewport"
        );
        // Rect seguro [0,40,300,180]; panel 200×80 centrado:
        // x=(300−200)/2=50; y=40+(140−80)/2=70.
        assert_eq!(
            crate::overlay::absolute_rect(&tree, panel),
            Some([50.0, 70.0, 200.0, 80.0]),
            "el panel se centra en el content box seguro de la capa"
        );
    }

    #[test]
    fn dialog_panel_is_confined_to_narrow_safe_rect_without_panic() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        // Safe area horizontal muy estrecha: 100 px entre insets izquierda y
        // derecha en una viewport de 300.
        let layer = tree.create_widget(
            Some(root),
            dialog_layer_style([100.0, 0.0, 100.0, 0.0]),
            Paint::None,
        );
        // El panel de producción pide 360 px: max_size 100% lo confina a 100.
        let panel = tree.create_widget(Some(layer), dialog_panel_style(), Paint::None);
        assert!(tree.compute_layout(
            root,
            Size {
                width: 300.0,
                height: 200.0
            }
        ));

        let rect = crate::overlay::absolute_rect(&tree, panel).expect("panel con layout");
        assert!(
            rect[2] <= 100.0,
            "el panel no excede el ancho seguro ({})",
            rect[2]
        );
        assert!(
            rect[0] >= 100.0 && rect[0] + rect[2] <= 200.0,
            "el panel queda confinado al rect seguro horizontal: {rect:?}"
        );
    }

    #[test]
    fn open_with_zero_system_insets_keeps_legacy_full_viewport_centering() {
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);
        let layer = match dialog.layer() {
            Some(id) => id,
            None => panic!("layer ausente"),
        };
        assert_eq!(
            tree.style(layer).padding,
            Rect::length(0.0),
            "sin insets de sistema la capa no añade padding"
        );
    }

    /// U3b-3: los slots `set_on_click`/`set_on_key` del usuario NO rompen el
    /// cierre por backdrop ni el trap de `Tab`. El click en el panel no cierra
    /// (su listener no-op lo traga) y el slot del usuario igual corre.
    #[test]
    fn control_listener_dialog_user_slots_keep_close_and_tab_trap() {
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);
        let layer = match dialog.layer() {
            Some(id) => id,
            None => panic!("layer ausente"),
        };
        let panel = match dialog.panel() {
            Some(id) => id,
            None => panic!("panel ausente"),
        };

        let user_layer_clicks = Rc::new(Cell::new(0_u32));
        {
            let clicks = Rc::clone(&user_layer_clicks);
            tree.set_on_click(
                layer,
                Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                    clicks.set(clicks.get() + 1);
                }),
            );
        }
        let user_panel_clicks = Rc::new(Cell::new(0_u32));
        {
            let clicks = Rc::clone(&user_panel_clicks);
            tree.set_on_click(
                panel,
                Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                    clicks.set(clicks.get() + 1);
                }),
            );
        }
        let user_keys = Rc::new(Cell::new(0_u32));
        {
            let keys = Rc::clone(&user_keys);
            tree.set_on_key(
                panel,
                Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| -> bool {
                    keys.set(keys.get() + 1);
                    false
                }),
            );
        }

        // Click en el panel: no cierra y el slot del usuario corre (el
        // listener no-op del control no corta la capa primaria).
        tree.invoke_on_click(panel);
        assert!(
            dialog.is_open(),
            "un click en el panel no cierra el diálogo"
        );
        assert_eq!(
            user_panel_clicks.get(),
            1,
            "el slot on_click del usuario corre en el panel"
        );

        // El trap de Tab sigue consumiendo aunque el slot on_key esté ocupado.
        assert!(
            tree.invoke_on_key(panel, &key(EngineKey::Tab)),
            "Tab se consume por el listener Component (trap)"
        );
        assert_eq!(
            user_keys.get(),
            0,
            "las teclas consumidas por el control no llegan al slot del usuario"
        );

        // Click en el backdrop: cierra aunque el usuario haya ocupado su slot.
        tree.invoke_on_click(layer);
        assert!(
            !dialog.is_open(),
            "el backdrop sigue cerrando con el slot del usuario ocupado"
        );
    }

    /// U3b-3: el desmonte del scope libera los listeners del control
    /// (`has_listener == false`), no solo sus nodos.
    #[test]
    fn control_listener_dialog_scope_dismount_releases_listeners() {
        let mut tree = WidgetTree::new();
        let _root = node(&mut tree, None);
        let mut scope = Scope::new();
        let mut dialog = Dialog::new(&scope, &mut tree, props(), |tree, scope, parent| {
            let id = node(tree, Some(parent));
            scope.own_in(tree, id).expect("scope del diálogo vinculado")
        });
        dialog.open(&mut tree);

        let listeners = match dialog.state.borrow().content.as_ref() {
            Some(content) => content.listeners.clone(),
            None => panic!("abierto debe tener contenido"),
        };
        assert_eq!(
            listeners.len(),
            3,
            "click de capa, click de panel y teclado"
        );
        assert!(
            listeners
                .iter()
                .all(|listener| tree.has_listener(*listener)),
            "los listeners Component quedan registrados"
        );

        scope.dismount(&mut tree);

        assert!(
            listeners
                .iter()
                .all(|listener| !tree.has_listener(*listener)),
            "el dismount del scope libera los listeners del diálogo"
        );
        assert!(!dialog.is_open());
    }
}
