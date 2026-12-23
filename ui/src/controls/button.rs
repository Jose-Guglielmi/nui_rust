//! F-06 — `Button`: UNA activación semántica con tres rutas de entrada.
//!
//! # Contrato de activación (tres rutas, un único callback)
//!
//! Un botón no "hace click": **se activa**. La intención semántica
//! (`on_activate`) es independiente del dispositivo que la produjo y todas las
//! rutas convergen en la misma función interna ([`fire`]):
//!
//! 1. **Puntero** — un listener `Click` en fase [`ListenerPhase::Component`]
//!    (`WidgetTree::add_click_listener_with_phase`) sobre el nodo del botón. El
//!    engine ya resuelve el patrón "contenedor con handler + texto hijo" vía
//!    `click_ancestor_or_self` (el routing cuenta listeners de cualquier fase),
//!    así que el click sobre el label también activa. El slot
//!    `set_on_click` queda **libre para el usuario**.
//! 2. **Teclado** — `WidgetTree::add_key_handler` (Component, consumidor):
//!    `Enter` y `Space` activan
//!    **solo si el botón tiene el foco** (`WidgetTree::focused() == id`). En el
//!    vocabulario real del engine `Space` llega como
//!    [`EngineKey::Character(' ')`](engine::keyboard::EngineKey) (ver la
//!    prioridad de mapeo de `keyboard.rs`), no como una tecla nombrada.
//! 3. **Programática** — [`ButtonHandle::activate`], para tests, atajos de
//!    teclado de la app y futuras capas de accesibilidad. Es la MISMA ruta:
//!    respeta `disabled` igual que las otras dos.
//!
//! `on_activate` NO es `on_click`: el click crudo es un detalle del puntero que
//! el engine expone y que este control usa como *una* de sus entradas; el
//! callback del usuario nunca recibe eventos, solo la activación semántica.
//!
//! # `disabled` gana sobre todo
//!
//! Si el botón está deshabilitado, ninguna de las tres rutas invoca el
//! callback. El click y `activate()` son no-op; `Enter`/`Space` se **consumen**
//! (devuelven `true` desde el key handler) para que la tecla no se filtre a
//! otra semántica, pero no activan. El estado visual pasa a
//! [`ControlState::Disabled`] y el resolver del tema tiñe fondo y contenido con
//! `disabled_overlay`.
//!
//! # Estados visuales: SOLO pintura (contrato M-04)
//!
//! `hover`, `pressed` y `disabled` cambian **únicamente el color** de fondo y
//! de texto con [`WidgetTree::set_paint`] y [`StyleResolver`]. Nunca se llama
//! a `set_style`, `set_children` ni se recrea el subárbol:
//!
//! * El color de un [`Paint::Solid`] y el color de un [`Paint::Text`] NO
//!   participan del *measure* del engine (`paint_affects_measure` compara
//!   contenido/tamaño/familia/peso, no el color), así que estas transiciones
//!   solo suben `paint_dirty`. No invalidan taffy ni re-shapean el texto;
//!   únicamente se re-empaqueta la escena (barato).
//! * Cambiar el estilo o los hijos sí invalidaría layout y shaping, y además
//!   perdería handlers/foco: nada de eso ocurre en una transición de estado.
//!
//! El hover del puntero se conecta a listeners `HoverEnter`/`HoverLeave` en
//! fase [`ListenerPhase::Component`] (los slots `set_on_hover_*` quedan libres
//! para el usuario), que a su vez delegan en el mismo camino de pintura que
//! [`ButtonHandle::set_hover`]; el estado también
//! puede forzarse programáticamente (útil en tests y en estados compuestos).
//!
//! # Tema
//!
//! El [`Theme`] viaja por [`ContextStore`]: `mount_button` hace
//! `ctx.resolve::<Theme>()` y, si nadie lo proveyó, cae a `Theme::light()`
//! (documentado: el contexto es la vía normal; `light` es el defecto seguro).
//! El tema se captura al montar y se guarda junto al estado del control.
//!
//! # Propiedad y handles
//!
//! El nodo del botón y su nodo de texto quedan registrados en el [`Scope`]
//! (`scope.own`). El [`ButtonHandle`] NO es RAII: tras `scope.dismount` todos
//! sus métodos con árbol son no-op silenciosos (guard `WidgetTree::contains`),
//! y `activate()` consulta `Scope::is_mounted` porque su firma no recibe el
//! árbol. Los métodos con árbol (`set_label`, `set_disabled`, `set_hover`,
//! `set_pressed`) aplican cambios SOBRE EL MISMO [`WidgetId`]: `set_label`
//! actualiza el nodo de texto hijo sin recrear el botón.
//!
//! # Límite v1: indicador de foco = tinte de fondo
//!
//! El engine v1 no tiene primitiva de borde/anillo por widget, así que este
//! control NO añade un nodo extra (eso cambiaría la jerarquía visual por un
//! estado de pintura). El foco se usa para HABILITAR la activación por teclado
//! y, además, se hace VISIBLE con un **tinte de fondo**: al ganar el foco
//! (listener `Focus` en fase [`ListenerPhase::Component`]; el slot
//! `set_on_focus` queda libre) el estado visual pasa a
//! [`ControlState::FocusVisible`] y el `focus_ring` del tema se mezcla sobre el
//! fondo base con [`StyleResolver::overlay`] a la intensidad
//! [`FOCUS_TINT_ALPHA`]. Al perderlo (listener `Blur` de la misma fase) se vuelve al
//! fondo del estado vigente. Todo es paint-only: no hay borde inventado ni
//! cambio de layout. Si la variante ya usa el mismo color que el anillo
//! (`Primary` en [`Theme::light`]), el tinte es un no-op visual (documentado:
//! la primitiva de anillo real queda pendiente en el engine).
//!
//! # Accesibilidad (semántica declarativa, v1)
//!
//! [`ButtonHandle::describe_semantics`] instala en el [`SemanticStore`] del
//! LLAMADOR una [`SemanticInfo`] con:
//!
//! * rol [`SemanticRole::Button`];
//! * nombre accesible = label **vigente** (si [`ButtonHandle::set_label`]
//!   cambió el texto, hay que volver a describir);
//! * `disabled` = estado actual ([`SemanticInfo::with_disabled`]).
//!
//! El store NO vive en el control (el crate `ui` no guarda estado global): el
//! llamador lo posee, lo expone a su `App` y es quien invoca el método tras
//! montar y tras cada cambio relevante.
//!
//! **Límite v1 (sin auto-sync)**: el control no observa sus propios cambios ni
//! escribe el store por su cuenta. `set_label`/`set_disabled` solo repintan;
//! si el árbol de accesibilidad debe reflejar el cambio, el llamador vuelve a
//! llamar a `describe_semantics`. La sincronización automática (binding
//! estado→store) queda para una fase posterior.

use std::cell::RefCell;
use std::rc::Rc;

use engine::keyboard::{EngineKey, KeyInfo};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore};
use engine::taffy::prelude::{AlignItems, JustifyContent, Style, auto, length, zero};
use engine::taffy::{Rect, Size};
use engine::tree::{Paint, TreeId, WidgetId, WidgetTree};
use engine::{ListenerId, ListenerPhase};

use crate::compose::TreeHandle;
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::theme::{Color, ControlState, StyleResolver, Theme, Variant};
use crate::tree_identity::same_tree;

/// Padding horizontal del botón, px lógicos.
const PADDING_X: f32 = 12.0;

/// Radio de las esquinas del fondo del botón, px lógicos.
const CORNER_RADIUS: f32 = 8.0;

/// Peso tipográfico del label (CSS 100..=900).
const LABEL_WEIGHT: f32 = 600.0;

/// Intensidad del tinte de foco sobre el fondo (`focus_ring` mezclado al
/// `FocusVisible`). Ver "Límite v1: indicador de foco" en la doc del módulo.
const FOCUS_TINT_ALPHA: f32 = 0.35;

/// Callback de activación semántica.
type ActivateFn = Box<dyn FnMut() + 'static>;

/// Estado compartido entre el handle y los handlers del engine.
///
/// Los handlers (`Click`, `Key`, hover) viven DENTRO del [`WidgetTree`] y no
/// pueden pedir prestado el handle: capturan un clon de este `Rc`. Así las
/// tres rutas de activación y los métodos programáticos leen/escriben el
/// MISMO estado (`disabled`, `hover`, `pressed`, callback).
type SharedState = Rc<RefCell<ButtonState>>;

/// Datos mutables de un botón montado.
struct ButtonState {
    /// Texto vigente del label (fuente de verdad del nodo de texto).
    label: String,
    /// Variante visual del tema.
    variant: Variant,
    /// Tema capturado del contexto al montar.
    theme: Theme,
    /// Si está deshabilitado, `Disabled` gana sobre cualquier otro estado.
    disabled: bool,
    /// Estado de hover (puntero sobre el control o forzado por API).
    hover: bool,
    /// Estado de pulsado (forzado por API; el engine no expone press-up/down).
    pressed: bool,
    /// Foco de teclado visible: habilita teclado y tiñe el fondo.
    focus: bool,
    /// Overrides explícitos de la vista; `None` conserva las métricas/tokens del tema.
    background: Option<Color>,
    content: Option<Color>,
    font_size: Option<f32>,
    /// Activación semántica. Se extrae antes de invocarla (patrón take/restore
    /// del engine) para que el callback pueda reentrar en el handle sin
    /// paniquear el `RefCell`.
    on_activate: Option<ActivateFn>,
}

impl ButtonState {
    /// Estado visual resuelto: `Disabled` gana; después `Pressed`, `Hover`,
    /// `FocusVisible`, `Normal`. El foco se pinta como tinte de fondo (no hay
    /// primitiva de anillo en el engine v1).
    fn control_state(&self) -> ControlState {
        if self.disabled {
            ControlState::Disabled
        } else if self.pressed {
            ControlState::Pressed
        } else if self.hover {
            ControlState::Hover
        } else if self.focus {
            ControlState::FocusVisible
        } else {
            ControlState::Normal
        }
    }
}

/// Props de un botón.
pub struct ButtonProps {
    /// Texto visible del botón.
    pub label: String,
    /// Variante visual resuelta por el tema.
    pub variant: Variant,
    /// Si `true`, ninguna ruta de activación invoca `on_activate`.
    pub disabled: bool,
    /// Activación semántica: click de puntero O `Enter`/`Space` con foco O
    /// [`ButtonHandle::activate`]. NO es `on_click`.
    pub on_activate: Option<ActivateFn>,
}

/// Handle explícito de un botón montado.
///
/// No es RAII: el dueño es el [`Scope`]. Tras `dismount` los métodos con árbol
/// son no-op (guard `contains`) y `activate()` es no-op (`is_mounted`).
pub struct ButtonHandle {
    /// Id del nodo raíz del botón.
    id: WidgetId,
    /// Árbol donde se montó el botón (contrato 2D.0 §5.5).
    tree: TreeId,
    /// Id del nodo hijo de texto (el label).
    text_id: WidgetId,
    /// Scope dueño (para invalidar `activate()` tras el desmonte).
    scope: Scope,
    /// Estado compartido con los handlers.
    state: SharedState,
    /// Ids de los listeners `Component` del control (ya registrados en el
    /// `scope`, que los libera en `dismount`). Se retienen para que los tests
    /// puedan verificar `has_listener` tras el desmonte (el engine no expone
    /// ninguna enumeración de ids); el control no los reemplaza dinámicamente.
    #[cfg_attr(not(test), allow(dead_code))]
    listeners: Vec<ListenerId>,
}

impl TreeHandle for ButtonHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl ButtonHandle {
    /// Identidad de árbol que trata un handle muerto como no-op sin
    /// diagnóstico: un handle muerto acepta cualquier árbol en silencio.
    fn tree_matches(&self, tree: &WidgetTree) -> bool {
        if self.id == WidgetId::dangling() || !self.scope.is_mounted() {
            return false;
        }
        same_tree(self.tree, tree)
    }

    /// Id del nodo del botón (estable mientras el scope no lo desmonte).
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Cambia el label SIN recrear el botón: actualiza el `Paint::Text` del
    /// nodo hijo con el mismo [`WidgetId`] (solo su `content` cambia, así que
    /// el engine invalida shape/layout según su propio fingerprint). No-op si
    /// el scope ya desmontó el nodo o si el texto es idéntico.
    pub fn set_label(&mut self, tree: &mut WidgetTree, label: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.label == label {
                return;
            }
            state.label = label.to_owned();
        }
        paint_button(tree, self.id, self.text_id, &self.state);
    }

    /// Sustituye la acción de activación sin recrear el botón ni sus handlers.
    pub fn set_on_activate(&mut self, callback: Option<Box<dyn FnMut() + 'static>>) {
        if self.id == WidgetId::dangling() || !self.scope.is_mounted() {
            return;
        }
        self.state.borrow_mut().on_activate = callback;
    }

    /// Actualiza los estilos explícitos del botón sin reemplazarlo.
    ///
    /// `None` restaura el token de tema (fondo/texto) o el valor base del
    /// control (radio); los estados interactivos siguen modulando el fondo.
    pub fn set_view_style(
        &mut self,
        tree: &mut WidgetTree,
        background: Option<[f32; 4]>,
        content: Option<[f32; 4]>,
        radius: Option<f32>,
        font_size: Option<f32>,
    ) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.background = background.map(|c| Color::new(c[0], c[1], c[2], c[3]));
            state.content = content.map(|c| Color::new(c[0], c[1], c[2], c[3]));
            state.font_size = font_size;
        }
        tree.set_corner_radius(self.id, radius.unwrap_or(CORNER_RADIUS));
        paint_button(tree, self.id, self.text_id, &self.state);
    }

    /// Cambia el estado deshabilitado y repinta. Con `disabled == true`, el
    /// click, `Enter`/`Space` y `activate()` dejan de invocar el callback.
    pub fn set_disabled(&mut self, tree: &mut WidgetTree, disabled: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.disabled == disabled {
                return;
            }
            state.disabled = disabled;
        }
        paint_button(tree, self.id, self.text_id, &self.state);
    }

    /// Fija el estado visual de hover (paint-only). Normalmente lo maneja el
    /// handler de hover del engine; este método permite forzarlo en tests o en
    /// estados compuestos. No-op si ya está en ese valor o si el nodo murió.
    pub fn set_hover(&mut self, tree: &mut WidgetTree, hover: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.hover == hover {
                return;
            }
            state.hover = hover;
        }
        paint_button(tree, self.id, self.text_id, &self.state);
    }

    /// Fija el estado visual de pulsado (paint-only). No-op si ya está en ese
    /// valor o si el nodo murió.
    pub fn set_pressed(&mut self, tree: &mut WidgetTree, pressed: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.pressed == pressed {
                return;
            }
            state.pressed = pressed;
        }
        paint_button(tree, self.id, self.text_id, &self.state);
    }

    /// Activación PROGRAMÁTICA: misma ruta que el click y el teclado (mismo
    /// callback, mismo chequeo de `disabled`). No-op tras el desmonte del
    /// scope: la firma no recibe el árbol y el scope es el guard de vida.
    pub fn activate(&mut self) {
        if self.id == WidgetId::dangling() || !self.scope.is_mounted() {
            return;
        }
        fire(&self.state);
    }

    /// Instala/actualiza la descripción accesible del botón en `store`.
    ///
    /// Rol [`SemanticRole::Button`], nombre accesible = label vigente y
    /// [`SemanticInfo::with_disabled`] con el estado actual. No-op tras el
    /// desmonte del scope.
    ///
    /// v1 sin auto-sync: el control no observa sus cambios; el llamador debe
    /// volver a llamar tras `set_label`/`set_disabled` para refrescar el store
    /// (ver "Accesibilidad" en la doc del módulo).
    pub fn describe_semantics(&mut self, store: &mut SemanticStore) {
        if self.id == WidgetId::dangling() || !self.scope.is_mounted() {
            return;
        }
        let state = self.state.borrow();
        let info = SemanticInfo::new(SemanticRole::Button, state.label.as_str())
            .with_disabled(state.disabled);
        store.set_semantic(self.id, info);
    }
}

/// Monta un botón bajo `parent` (o como raíz), registra sus nodos en `scope` y
/// devuelve su handle.
///
/// El tema se resuelve de `ctx` (fallback `Theme::light()`, ver la doc del
/// módulo). Crea el nodo contenedor + el nodo de texto del label y conecta las
/// tres rutas de activación.
#[must_use]
pub fn mount_button(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: ButtonProps,
) -> ButtonHandle {
    let theme = ctx.resolve::<Theme>().unwrap_or_else(|_| Theme::light());

    let state: SharedState = Rc::new(RefCell::new(ButtonState {
        label: props.label,
        variant: props.variant,
        theme,
        disabled: props.disabled,
        hover: false,
        pressed: false,
        focus: false,
        background: None,
        content: None,
        font_size: None,
        on_activate: props.on_activate,
    }));

    match scope.bind(tree) {
        Ok(()) => {}
        Err(crate::scope::ScopeBindError::Disposed) => {
            // Caso legítimo 2A/2B: scope terminal; handle muerto sin nodos.
            return ButtonHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                text_id: WidgetId::dangling(),
                scope: scope.clone(),
                state,
                listeners: Vec::new(),
            };
        }
        Err(crate::scope::ScopeBindError::TreeMismatch { .. }) => {
            debug_assert!(false, "mount_button: el scope pertenece a otro árbol");
            return ButtonHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                text_id: WidgetId::dangling(),
                scope: scope.clone(),
                state,
                listeners: Vec::new(),
            };
        }
    }

    let height = state.borrow().theme.control_height;
    let button_style = Style {
        size: Size {
            width: auto(),
            height: length(height),
        },
        flex_shrink: 0.0,
        align_items: AlignItems::CENTER,
        justify_content: JustifyContent::CENTER,
        padding: Rect {
            left: length(PADDING_X),
            right: length(PADDING_X),
            top: zero(),
            bottom: zero(),
        },
        ..Style::default()
    };

    let id = tree.create_widget(parent, button_style, Paint::None);
    // El radio es una propiedad del NODO (una sola vez): los repintados de
    // hover/press/focus solo cambian el color del `Solid`.
    tree.set_corner_radius(id, CORNER_RADIUS);
    // El nodo nace con `FocusPolicy::NONE`: la raíz del botón es el único
    // destino de foco del control.
    tree.set_focusable(id, true);
    // La procedencia ya se validó: un error de `own_in` es una invariante
    // rota. Se deshace el nodo recién creado y el handle queda muerto.
    let id = match scope.own_in(tree, id) {
        Ok(owned) => owned,
        Err(error) => {
            debug_assert!(
                false,
                "mount_button: own_in(root) falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            return ButtonHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                text_id: WidgetId::dangling(),
                scope: scope.clone(),
                state,
                listeners: Vec::new(),
            };
        }
    };
    let text_style = Style {
        flex_shrink: 0.0,
        ..Style::default()
    };
    // El label es decorativo: nace `NONE` como todo nodo nuevo.
    let text_id = tree.create_widget(Some(id), text_style, Paint::None);
    let text_id = match scope.own_in(tree, text_id) {
        Ok(owned) => owned,
        Err(error) => {
            debug_assert!(
                false,
                "mount_button: own_in(label) falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            return ButtonHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                text_id: WidgetId::dangling(),
                scope: scope.clone(),
                state,
                listeners: Vec::new(),
            };
        }
    };

    let mut listeners = Vec::with_capacity(6);

    // Ruta 1: click de puntero (el engine ya camina al ancestro con handler,
    // así que el click sobre el texto hijo también llega aquí). Listener
    // `Component`: el slot `set_on_click` queda libre para el usuario y el
    // nodo sigue siendo objetivo de click porque el routing cuenta listeners
    // de cualquier fase.
    let click_state = Rc::clone(&state);
    let listener = tree.add_click_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
            fire(&click_state);
        }),
    );
    listeners.push(scope.own_listener(listener));

    // Ruta 2: teclado. `Enter` y `Space` (Character(' ') en el vocabulario del
    // engine) con foco. `disabled` consume la tecla pero no activa. Handler
    // `Component` CONSUMIDOR: el slot `set_on_key` del usuario nunca ve estas
    // teclas porque la cadena se corta en el primer `true`.
    let key_state = Rc::clone(&state);
    let key_id = id;
    let listener = tree.add_key_handler(
        id,
        Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| -> bool {
            let is_activation = matches!(info.key, EngineKey::Enter | EngineKey::Character(' '));
            if !is_activation {
                return false;
            }
            // `route_key` solo entrega al widget con foco, pero el handler se
            // puede invocar directamente (tests, accesibilidad): la condición
            // de foco es parte del contrato, no una suposición del ruteo.
            if tree.focused() != Some(key_id) {
                return false;
            }
            if key_state.borrow().disabled {
                return true;
            }
            fire(&key_state);
            true
        }),
    );
    listeners.push(scope.own_listener(listener));

    // Hover real del puntero → mismo camino de pintura que set_hover.
    let enter_state = Rc::clone(&state);
    let enter_text = text_id;
    let listener = tree.add_hover_enter_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            {
                let mut state = enter_state.borrow_mut();
                if state.hover {
                    return;
                }
                state.hover = true;
            }
            paint_button(tree, id, enter_text, &enter_state);
        }),
    );
    listeners.push(scope.own_listener(listener));

    let leave_state = Rc::clone(&state);
    let leave_text = text_id;
    let listener = tree.add_hover_leave_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            {
                let mut state = leave_state.borrow_mut();
                if !state.hover {
                    return;
                }
                state.hover = false;
            }
            paint_button(tree, id, leave_text, &leave_state);
        }),
    );
    listeners.push(scope.own_listener(listener));

    // Foco visible (paint-only): tinte de fondo del `focus_ring` mientras el
    // botón conserva el foco de teclado. Ver la doc del módulo.
    let focus_state = Rc::clone(&state);
    let listener = tree.add_focus_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            {
                let mut state = focus_state.borrow_mut();
                if state.focus {
                    return;
                }
                state.focus = true;
            }
            paint_button(tree, id, text_id, &focus_state);
        }),
    );
    listeners.push(scope.own_listener(listener));

    let blur_state = Rc::clone(&state);
    let listener = tree.add_blur_listener_with_phase(
        id,
        ListenerPhase::Component,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            {
                let mut state = blur_state.borrow_mut();
                if !state.focus {
                    return;
                }
                state.focus = false;
            }
            paint_button(tree, id, text_id, &blur_state);
        }),
    );
    listeners.push(scope.own_listener(listener));

    paint_button(tree, id, text_id, &state);
    ButtonHandle {
        id,
        tree: tree.id(),
        text_id,
        scope: scope.clone(),
        state,
        listeners,
    }
}

/// Aplica el estado visual (fondo + color del label) con `set_paint`.
///
/// PAINT-ONLY por contrato (M-04): no toca estilo, hijos ni tamaño. El color
/// de `Solid` y el de `Text` no participan del measure, así que el engine
/// sube solo `paint_dirty`; taffy y el shaping del label quedan intactos.
fn paint_button(tree: &mut WidgetTree, id: WidgetId, text_id: WidgetId, state: &SharedState) {
    if !tree.contains(id) {
        return;
    }
    // Se resuelven TODOS los valores con el estado prestado y se suelta el
    // borrow antes de mutar el árbol (los setters no deben correr con el
    // `RefCell` tomado).
    let (background, content, label, font_size, font_family) = {
        let state = state.borrow();
        let resolver = StyleResolver::new(&state.theme, state.variant, state.control_state());
        // Indicador de foco v1 = tinte de fondo: sin primitiva de borde en el
        // engine, el `focus_ring` se mezcla sobre el fondo base.
        let base = state
            .background
            .unwrap_or_else(|| resolver.resolve_background());
        let mut background = if state.background.is_some() {
            match state.control_state() {
                ControlState::Hover => StyleResolver::overlay(base, state.theme.hover_overlay),
                ControlState::Pressed => StyleResolver::overlay(base, state.theme.pressed_overlay),
                ControlState::Disabled => {
                    StyleResolver::overlay(base, state.theme.disabled_overlay)
                }
                _ => base,
            }
        } else {
            base
        };
        if let Some(ring) = resolver.resolve_focus_ring() {
            let tint = Color::new(ring.r, ring.g, ring.b, FOCUS_TINT_ALPHA);
            background = StyleResolver::overlay(background, tint);
        }
        (
            color_to_rgba(background),
            color_to_rgba(state.content.unwrap_or_else(|| resolver.resolve_content())),
            state.label.clone(),
            state.font_size.unwrap_or(state.theme.font_size),
            state.theme.font_family.clone(),
        )
    };

    tree.set_paint(id, Paint::Solid { color: background });

    if tree.contains(text_id) {
        tree.set_paint(
            text_id,
            Paint::Text {
                content: label,
                font_size,
                color: content,
                family: Some(font_family),
                weight: Some(LABEL_WEIGHT),
            },
        );
    }
}

/// Ruta ÚNICA de activación semántica, compartida por puntero, teclado y API
/// programática.
///
/// Extrae el callback antes de invocarlo (take/restore, igual que los
/// handlers del engine): así el callback puede llamar a métodos del handle
/// (`set_hover`, `set_disabled`, …) sin reentrar en un `RefCell` ya prestado.
/// `disabled` se consulta ANTES de extraer: ninguna ruta lo salta.
fn fire(state: &SharedState) {
    let mut callback = {
        let mut state = state.borrow_mut();
        if state.disabled {
            return;
        }
        match state.on_activate.take() {
            Some(callback) => callback,
            None => return,
        }
    };
    callback();
    // Restaurar si el callback no lo reemplazó (misma semántica take/restore
    // del engine; un panic dentro del callback pierde el callback, trade-off
    // documentado del motor).
    let mut state = state.borrow_mut();
    if state.on_activate.is_none() {
        state.on_activate = Some(callback);
    }
}

/// Convierte un [`Color`] del tema a RGBA sRGB `[f32; 4]` (el formato de
/// `Paint::Solid`/`Paint::Text` del engine).
fn color_to_rgba(color: Color) -> [f32; 4] {
    [color.r, color.g, color.b, color.a]
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use engine::keyboard::KeyModifiers;
    use engine::scene::Scene;

    use super::*;

    /// Viewport lógica del layout de prueba.
    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 300.0,
        }
    }

    /// Raíz de prueba (contenedor invisible).
    fn root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, Style::default(), Paint::None)
    }

    /// Contador de activaciones compartible con el callback.
    fn counter() -> Rc<Cell<u32>> {
        Rc::new(Cell::new(0))
    }

    /// Props con callback que incrementa `hits`.
    fn props(hits: &Rc<Cell<u32>>) -> ButtonProps {
        let hits = Rc::clone(hits);
        ButtonProps {
            label: String::from("Ok"),
            variant: Variant::Primary,
            disabled: false,
            on_activate: Some(Box::new(move || hits.set(hits.get() + 1))),
        }
    }

    /// Pulsación de teclado neutralizada, sin modificadores.
    fn key(key: EngineKey, text: Option<char>) -> KeyInfo {
        KeyInfo {
            key,
            text,
            modifiers: KeyModifiers::default(),
        }
    }

    /// Color del `Paint::Solid` del widget (aserción de los tests).
    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color, .. } => *color,
            other => panic!("se esperaba Paint::Solid, obtuve {other:?}"),
        }
    }

    /// 1. La ruta de puntero (handler de click del engine) invoca
    ///    `on_activate`.
    #[test]
    fn click_activates() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));

        tree.invoke_on_click(handle.id());
        assert_eq!(hits.get(), 1, "el click de puntero activa una vez");
    }

    /// 2. `Enter` y `Space` activan con foco; otra tecla no.
    #[test]
    fn enter_and_space_activate_when_focused() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));
        let id = handle.id();
        tree.set_focus(Some(id));

        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Enter, Some('\r'))),
            "Enter se consume"
        );
        assert_eq!(hits.get(), 1, "Enter activa");

        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Character(' '), Some(' '))),
            "Space se consume"
        );
        assert_eq!(hits.get(), 2, "Space activa (Character(' ') en el engine)");

        assert!(
            !tree.invoke_on_key(id, &key(EngineKey::Escape, None)),
            "Escape no es tecla de activación"
        );
        assert_eq!(hits.get(), 2, "Escape no activa");
    }

    /// 3. `disabled` bloquea las TRES rutas: click, teclado y `activate()`.
    #[test]
    fn disabled_blocks_all_routes() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let mut handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));
        handle.set_disabled(&mut tree, true);
        let id = handle.id();

        tree.invoke_on_click(id);
        tree.set_focus(Some(id));
        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Enter, Some('\r'))),
            "la tecla se consume, pero no activa"
        );
        handle.activate();

        assert_eq!(hits.get(), 0, "disabled bloquea click, Enter y activate()");

        // Al rehabilitar, la activación vuelve por la misma ruta.
        handle.set_disabled(&mut tree, false);
        tree.invoke_on_click(id);
        assert_eq!(hits.get(), 1, "rehabilitado vuelve a activar");
    }

    /// 4. `hover`/`pressed` son SOLO pintura: invalidan la escena pero NO el
    ///    layout (ni el shaping: `set_paint` de color no re-mide).
    #[test]
    fn state_changes_are_paint_only() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let mut handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));

        let vp = viewport();
        assert!(tree.compute_layout(root, vp));
        let mut scene = Scene::new();
        tree.build_scene(&mut scene);
        assert!(
            !tree.needs_layout(vp) && !tree.needs_scene(),
            "baseline estable tras layout + escena"
        );

        handle.set_hover(&mut tree, true);
        assert!(tree.needs_scene(), "el color nuevo invalida la escena");
        assert!(
            !tree.needs_layout(vp),
            "hover NO invalida layout (paint-only, M-04)"
        );

        handle.set_pressed(&mut tree, true);
        assert!(tree.needs_scene(), "el color nuevo invalida la escena");
        assert!(
            !tree.needs_layout(vp),
            "pressed NO invalida layout (paint-only, M-04)"
        );
    }

    /// 5. `set_label` actualiza el nodo de texto hijo sin recrear el botón:
    ///    mismo id, mismo hijo, contenido nuevo.
    #[test]
    fn set_label_updates_text_node() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let mut handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));
        let button_id = handle.id();
        let children = tree.children(button_id);
        assert_eq!(children.len(), 1, "el botón tiene UN nodo de texto hijo");
        let text_id = children[0];

        handle.set_label(&mut tree, "Guardar");

        assert_eq!(handle.id(), button_id, "el botón NO se recrea");
        assert!(tree.contains(button_id));
        let children = tree.children(button_id);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0], text_id, "el nodo de texto es el MISMO");
        match tree.paint(text_id) {
            Paint::Text { content, .. } => assert_eq!(content, "Guardar"),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// 6. El tema se resuelve del contexto (`provide` gana); sin provide,
    ///    fallback a `Theme::light()`.
    #[test]
    fn theme_from_context_with_fallback() {
        // Con `Theme::dark` provisto.
        let dark = Theme::dark();
        let ctx_dark = ContextStore::new();
        ctx_dark.provide(dark.clone());
        let mut tree = WidgetTree::new();
        let root_dark = root(&mut tree);
        let scope_dark = Scope::new();
        let hits = counter();
        let handle = mount_button(
            &mut tree,
            &scope_dark,
            &ctx_dark,
            Some(root_dark),
            props(&hits),
        );

        let expected_dark = {
            let resolver = StyleResolver::new(&dark, Variant::Primary, ControlState::Normal);
            color_to_rgba(resolver.resolve_background())
        };
        let expected_light = {
            let light = Theme::light();
            let resolver = StyleResolver::new(&light, Variant::Primary, ControlState::Normal);
            color_to_rgba(resolver.resolve_background())
        };
        assert_ne!(
            expected_dark, expected_light,
            "los temas dark/light deben diferir para que el test discrimine"
        );
        assert_eq!(
            solid_color(&tree, handle.id()),
            expected_dark,
            "el fondo viene del Theme dark provisto por contexto"
        );

        // Sin provide: fallback documentado a `Theme::light`.
        let ctx_fallback = ContextStore::new();
        let root_light = root(&mut tree);
        let scope_light = Scope::new();
        let fallback = mount_button(
            &mut tree,
            &scope_light,
            &ctx_fallback,
            Some(root_light),
            props(&hits),
        );
        assert_eq!(
            solid_color(&tree, fallback.id()),
            expected_light,
            "sin provide, el tema por defecto es Theme::light"
        );
    }

    /// 7. El foco visible cambia el paint (tinte de fondo del `focus_ring`) y
    ///    es SOLO pintura: no invalida layout; blur restaura el fondo base.
    #[test]
    fn button_focus_changes_paint_paint_only() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        // Variante neutra: su base (`surface`) difiere del `focus_ring`, así
        // que el tinte es observable (en `Primary` claro ambos coinciden).
        let handle = mount_button(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            ButtonProps {
                label: String::from("Foco"),
                variant: Variant::Neutral,
                disabled: false,
                on_activate: Some(Box::new(move || hits.set(hits.get() + 1))),
            },
        );
        let id = handle.id();

        let vp = viewport();
        assert!(tree.compute_layout(root, vp));
        let mut scene = Scene::new();
        tree.build_scene(&mut scene);
        let normal = solid_color(&tree, id);
        assert!(
            !tree.needs_layout(vp) && !tree.needs_scene(),
            "baseline estable tras layout + escena"
        );

        tree.set_focus(Some(id));
        let focused = solid_color(&tree, id);
        assert_ne!(focused, normal, "el foco visible tiñe el fondo");
        assert!(tree.needs_scene(), "el color nuevo invalida la escena");
        assert!(
            !tree.needs_layout(vp),
            "focus NO invalida layout (paint-only, M-04)"
        );

        tree.set_focus(None);
        assert_eq!(
            solid_color(&tree, id),
            normal,
            "blur restaura el fondo base"
        );
    }

    /// 8. Semántica declarativa: rol Button, label vigente y `disabled` actual.
    ///    Re-describir tras los cambios refresca el store (v1 sin auto-sync).
    #[test]
    fn button_semantics_role_label_disabled() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let mut handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));
        let id = handle.id();
        let mut store = SemanticStore::default();
        handle.describe_semantics(&mut store);

        let info = match store.semantic(id) {
            Some(info) => info,
            None => panic!("describe_semantics debió insertar la info del botón"),
        };
        assert!(matches!(info.role, SemanticRole::Button), "rol Button");
        assert_eq!(info.label, "Ok", "el nombre accesible es el label vigente");
        assert!(!info.disabled, "habilitado por defecto");

        handle.set_label(&mut tree, "Guardar");
        handle.set_disabled(&mut tree, true);
        handle.describe_semantics(&mut store);

        let info = match store.semantic(id) {
            Some(info) => info,
            None => panic!("la descripción sigue instalada"),
        };
        assert_eq!(info.label, "Guardar", "re-describir toma el label nuevo");
        assert!(info.disabled, "re-describir toma el disabled actual");
    }

    /// 9. U3b-2: los slots `set_on_click`/`set_on_key` del usuario NO pisan el
    ///    control. El botón sigue activando (click/Enter/Space) y el click del
    ///    usuario también corre; las teclas consumidas por el control no
    ///    llegan al slot `on_key` del usuario.
    #[test]
    fn control_listener_user_slots_keep_button_working() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));
        let id = handle.id();

        let user_clicks = Rc::new(Cell::new(0u32));
        {
            let clicks = Rc::clone(&user_clicks);
            tree.set_on_click(
                id,
                Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                    clicks.set(clicks.get() + 1);
                }),
            );
        }
        let user_keys = Rc::new(Cell::new(0u32));
        {
            let keys = Rc::clone(&user_keys);
            tree.set_on_key(
                id,
                Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| -> bool {
                    keys.set(keys.get() + 1);
                    false
                }),
            );
        }

        tree.invoke_on_click(id);
        assert_eq!(
            hits.get(),
            1,
            "el control sigue activando con el slot ocupado"
        );
        assert_eq!(
            user_clicks.get(),
            1,
            "el handler de click del usuario también corre"
        );

        tree.set_focus(Some(id));
        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Enter, Some('\r'))),
            "Enter se consume por el listener Component"
        );
        assert_eq!(hits.get(), 2, "Enter sigue activando el botón");
        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Character(' '), Some(' '))),
            "Space se consume por el listener Component"
        );
        assert_eq!(hits.get(), 3, "Space sigue activando el botón");
        assert_eq!(
            user_keys.get(),
            0,
            "las teclas consumidas por el control no llegan al slot on_key del usuario"
        );
    }

    /// 10. U3b-2: un `set_on_hover_enter` del usuario no rompe el estado hover
    ///     del control: ambos handlers corren y el paint del control se aplica.
    #[test]
    fn control_listener_user_hover_does_not_break_button_state() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        // Variante neutra: hover difiere observablemente del fondo normal.
        let handle = mount_button(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            ButtonProps {
                label: String::from("Hover"),
                variant: Variant::Neutral,
                disabled: false,
                on_activate: Some(Box::new(move || hits.set(hits.get() + 1))),
            },
        );
        let id = handle.id();
        let normal = solid_color(&tree, id);

        let user_hovers = Rc::new(Cell::new(0u32));
        {
            let hovers = Rc::clone(&user_hovers);
            tree.set_on_hover_enter(
                id,
                Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                    hovers.set(hovers.get() + 1);
                }),
            );
        }

        tree.invoke_on_hover_enter(id);
        assert_eq!(user_hovers.get(), 1, "el hover del usuario corre");
        assert_ne!(
            solid_color(&tree, id),
            normal,
            "el control sigue aplicando su estado hover"
        );

        tree.invoke_on_hover_leave(id);
        assert_eq!(
            solid_color(&tree, id),
            normal,
            "el leave del control restaura el fondo base"
        );
    }

    /// 11. U3b-2: desmontar el scope libera TODOS los listeners del control
    ///     (`has_listener == false`), no solo sus nodos.
    #[test]
    fn control_listener_scope_dismount_releases_button_listeners() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let hits = counter();

        let handle = mount_button(&mut tree, &scope, &ctx, Some(root), props(&hits));
        let listeners = handle.listeners.clone();
        assert_eq!(
            listeners.len(),
            6,
            "click, key, hover enter, hover leave, focus y blur"
        );
        assert!(
            listeners
                .iter()
                .all(|listener| tree.has_listener(*listener)),
            "los listeners Component quedan registrados"
        );

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert!(
            listeners
                .iter()
                .all(|listener| !tree.has_listener(*listener)),
            "el dismount del scope libera los listeners del control"
        );
    }
}
