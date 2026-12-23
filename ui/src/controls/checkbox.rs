//! F-06 — Checkbox con distinción CONTROLADO / NO CONTROLADO.
//!
//! Un checkbox es un booleano con una etiqueta. La diferencia entre las dos
//! variantes no es cosmética: cambia **quién es la fuente de verdad** del
//! valor y quién escribe el estado visual.
//!
//! # Contrato F-06: controlado vs no controlado
//!
//! | Aspecto | Controlado (`mount_checkbox_controlled`) | No controlado (`mount_checkbox_uncontrolled`) |
//! |---|---|---|
//! | Fuente de verdad | `Signal<bool>` del llamador (externa) | `Signal<bool>` privado del control (interna) |
//! | Quién crea la señal | El llamador | `mount_checkbox_uncontrolled` |
//! | Click / `toggle()` | `value.set(!actual)` + `on_change` | `interna.set(!actual)` + `on_change` |
//! | Quién escribe el visual | El binding señal→paint (el control NUNCA escribe el visual en el click) | El mismo binding señal→paint (la señal interna es la fuente) |
//! | Cambio externo de la señal | El visual SIGUE el cambio (binding) | No aplica: la señal no se expone |
//! | `on_change` | Corre cuando el CONTROL cambia el valor (click o `toggle()`) | Igual |
//! | `disabled` | Bloquea click, `toggle()` y la notificación | Igual |
//!
//! ## Controlled: la señal externa manda
//!
//! En la variante controlada el control **solo escribe la señal**. El click
//! ejecuta `value.set(!value.get())` y `on_change`; no toca ningún
//! `set_paint` del estado checked. El estado visual se actualiza por el
//! binding `señal → paint`, de modo que:
//!
//! * si el llamador hace `value.set(true)` por fuera, el checkbox se pinta
//!   checked sin que el control haya intervenido;
//! * si el control hace click, la señal cambia y el visual reacciona por el
//!   binding (no por una escritura directa del click).
//!
//! Esa es la prueba de que el visual NO es estado propio del control: es una
//! proyección de la señal externa.
//!
//! ## Uncontrolled: la señal interna es la fuente
//!
//! La variante no controlada crea su propia `Signal<bool>` y no expone una
//! señal externa. El click escribe esa señal y el mismo binding señal→paint
//! actualiza el visual. El handle permite consultar el valor (`is_checked`) y
//! alternarlo programáticamente (`toggle`) por la MISMA ruta que el click.
//!
//! # `on_change`
//!
//! El callback corre en cada cambio de valor que **origina el control**:
//! click o `toggle()` programático. No corre por escrituras externas a la
//! señal del llamador (en controlled, esas escrituras son responsabilidad de
//! quien las hace). Con `disabled`, el toggle ni escribe la señal ni notifica:
//! la ruta de cambio entera queda bloqueada.
//!
//! # Visual: paint-only (contrato M-04)
//!
//! * La casilla es un nodo `Paint::Solid`; la marca se dibuja con dos trazos
//!   redondeados `Paint::Solid`, sin assets nuevos.
//! * Checked/unchecked/hover/disabled se implementan SOLO con `set_paint`.
//!   Nunca se llama `set_style` ni `set_children` desde los handlers de
//!   estado: cambiar de estado no reconstruye el subárbol ni invalida layout.
//! * Los trazos del marcador son decorativos y no cambian de contenido ni
//!   tamaño: el estado cambia exclusivamente por color, sin ensuciar el
//!   measure de taffy.
//!
//! # Reactividad y drenaje
//!
//! El visual sigue a la señal mediante señales visuales derivadas
//! (`Signal<[f32; 4]>` para fondo del box y color del marcador) más
//! `bind_background`. La cadena es:
//!
//! ```text
//! source.set(v) ──► entrega ──► callback de sincronización ──► visual.set(color)
//!               ──► (siguiente drenaje) ──► binding de color ──► set_paint
//! ```
//!
//! Por eso, tras un cambio externo, la pintura se observa al agotar el
//! drenaje (`drain_ui` hasta que retorne `false`, como hace el frame del
//! engine). En producción el engine drena una vez por frame y el cambio se
//! pinta en el siguiente frame, sin re-layout.
//!
//! # Teclado y foco
//!
//! * La raíz del control (la casilla con su etiqueta) es el ÚNICO nodo
//!   enfocable: se marca con `WidgetTree::set_focusable(_, true)` al montar.
//!   Sus hijos decorativos (caja, marcador y texto de la etiqueta) nacen con
//!   `FocusPolicy::NONE`, así que el orden de `Tab` no se detiene en nodos que
//!   no representan al control.
//! * `Enter` y `Space` (que en el vocabulario del engine llega como
//!   `EngineKey::Character(' ')`) alternan el valor por la MISMA ruta que el
//!   click y [`CheckboxHandle::toggle`]: `perform_toggle` respeta `disabled`,
//!   escribe la señal y notifica `on_change` una sola vez. La tecla se
//!   consume siempre que haya foco en la casilla (también con `disabled`, para
//!   no filtrarla a otra semántica), pero no alterna nada si está bloqueado.
//! * El handler comprueba `WidgetTree::focused() == id` de forma explícita:
//!   `route_key` ya entrega solo al widget con foco, pero el handler puede
//!   invocarse directamente (tests, accesibilidad), y la condición de foco es
//!   parte del contrato, no una suposición del ruteo.
//!
//! Click, teclado y hover se implementan con listeners en fase
//! [`ListenerPhase::Component`] (`add_click_listener_with_phase`,
//! `add_key_handler`, `add_hover_enter/leave_listener_with_phase`) registrados
//! con [`Scope::own_listener`]. Los slots `set_on_click`/`set_on_key`/
//! `set_on_hover_*` quedan **libres para el usuario**: ocuparlos no desactiva
//! el control. El teclado es un handler CONSUMIDOR: `Enter`/`Space` se cortan
//! en el `Component` y no llegan al slot del usuario.
//!
//! # Ownership
//!
//! Igual que el resto de controles: el nodo pertenece al [`Scope`] que se
//! pasa a `mount_*`; soltar el handle no desmonta nada. Tras el dismount el
//! handle queda inerte (`alive` local a `false`) y `toggle`/`set_disabled`
//! son no-ops silenciosos. Las suscripciones de sincronización y los bindings
//! se cancelan en el cleanup del scope.
//!
//! # Tokens de color
//!
//! El control NO define paleta propia: resuelve el [`Theme`] del
//! [`ContextStore`] al montar (`ctx.resolve::<Theme>()`) y cae a
//! [`Theme::light`] si nadie lo proveyó, igual que `button.rs`. El fondo y el
//! marcador se calculan con [`StyleResolver`]:
//!
//! * `checked` usa [`Variant::Primary`] (`primary`/`on_primary`); `unchecked`
//!   parte del `surface` del tema teñido con `on_surface` al 25 %
//!   ([`StyleResolver::overlay`]), para que la casilla vacía se distinga del
//!   fondo de la fila (también `surface`).
//! * `hover` y `disabled` se expresan con [`ControlState`], de modo que los
//!   overlays del tema (`hover_overlay`, `disabled_overlay`) son la única
//!   fuente del tinte de estado.
//!
//! El resto del contrato (paint-only, señales visuales derivadas y
//! `bind_background`) no cambia: solo cambia DE DÓNDE salen los colores.
//!
//! # Accesibilidad (semántica declarativa, v1)
//!
//! [`CheckboxHandle::describe_semantics`] instala en el [`SemanticStore`] del
//! LLAMADOR una [`SemanticInfo`] con:
//!
//! * rol [`SemanticRole::Checkbox`];
//! * nombre accesible = label visible del control;
//! * [`SemanticInfo::with_checked`] con [`CheckboxHandle::is_checked`] (en
//!   controlled lee la señal externa; en no controlado, la interna);
//! * [`SemanticInfo::with_disabled`] con el flag vigente.
//!
//! El store no vive en el control: el llamador lo posee y decide cuándo
//! refrescar. **Límite v1 (sin auto-sync)**: ni el click/toggle ni un `set`
//! externo de la señal escriben el store; tras un cambio de valor hay que
//! volver a llamar a `describe_semantics`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::keyboard::{EngineKey, KeyInfo};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore};
use engine::state::{Signal, bind_background};
use engine::taffy::prelude::{Position, Rect, Size, auto, length};
use engine::taffy::{AlignItems, Display, FlexDirection, JustifyContent, Style};
use engine::tree::{Paint, TreeId, WidgetId, WidgetTree};
use engine::{ListenerId, ListenerPhase};

use crate::compose::{ContainerProps, TreeHandle, mount_container, mount_text, text_paint};
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::theme::{Color, ControlState, StyleResolver, Theme, Variant};
use crate::tree_identity::same_tree;

/// Callback de cambio de valor del checkbox.
type ChangeFn = Box<dyn FnMut(bool) + 'static>;

/// Ranura compartida del callback de cambio (entre el handle y el handler de
/// click). El alias evita repetir el tipo complejo en firmas internas.
type ChangeSlot = Rc<RefCell<Option<ChangeFn>>>;

/// Tamaño lógico de la casilla (px).
const BOX_SIZE: f32 = 18.0;
/// Radio de las esquinas de la casilla (px).
const BOX_RADIUS: f32 = 4.0;
/// Radio de las esquinas del marcador (px).
const MARK_RADIUS: f32 = 2.0;
/// Tamaño de fuente de la etiqueta (px lógicos).
const LABEL_FONT_SIZE: f32 = 14.0;
/// Separación entre casilla y etiqueta (px).
const LABEL_GAP: f32 = 8.0;

/// Color del marcador cuando debe ser invisible (unchecked/disabled).
const TRANSPARENT: [f32; 4] = [0.0, 0.0, 0.0, 0.0];

/// Intensidad del tinte de `on_surface` con el que se separa la casilla
/// UNCHECKED del fondo de la fila.
///
/// Sin este tinte, el base `surface` de la variante neutra hacía la casilla
/// blanca sobre una fila `surface`: invisible salvo cuando estaba marcada. Un
/// 25 % de `on_surface` sobre `surface` da un gris claro (tema claro) o un
/// gris medio (tema oscuro): suficiente para verse sin competir con el acento
/// primario del estado checked.
const UNCHECKED_TINT_ALPHA: f32 = 0.25;

/// Base de la casilla UNCHECKED: `surface` teñido con `on_surface` al
/// [`UNCHECKED_TINT_ALPHA`], mezclado con [`StyleResolver::overlay`].
///
/// Se deriva del tema (no es un color fijo) para que funcione en claro y
/// oscuro; el resultado conserva el alfa de `surface`.
fn unchecked_base(theme: &Theme) -> Color {
    let tint = Color::new(
        theme.on_surface.r,
        theme.on_surface.g,
        theme.on_surface.b,
        UNCHECKED_TINT_ALPHA,
    );
    StyleResolver::overlay(theme.surface, tint)
}

/// Color de fondo de la casilla resuelto por el tema.
///
/// `disabled` y `hovered` se colapsan en [`ControlState`] (con `disabled`
/// ganando sobre hover, tal como documenta el tema). `checked` usa la variante
/// primaria; `unchecked` parte de [`unchecked_base`] (surface teñido, para
/// distinguirse del fondo de la fila) y aplica encima el overlay del estado
/// con [`StyleResolver::overlay`]. `pressed` y `focus_visible` no aplican al
/// checkbox.
fn box_color(theme: &Theme, checked: bool, disabled: bool, hovered: bool) -> [f32; 4] {
    let state = ControlState::from_flags(disabled, false, hovered, false);
    if checked {
        return StyleResolver::new(theme, Variant::Primary, state)
            .resolve_background()
            .to_array();
    }
    let base = unchecked_base(theme);
    let resolved = match state {
        ControlState::Normal | ControlState::FocusVisible => base,
        ControlState::Hover => StyleResolver::overlay(base, theme.hover_overlay),
        ControlState::Pressed => StyleResolver::overlay(base, theme.pressed_overlay),
        ControlState::Disabled => StyleResolver::overlay(base, theme.disabled_overlay),
    };
    resolved.to_array()
}

/// Color del marcador interior resuelto por el tema.
///
/// Solo se ve en `checked` y habilitado: es el contenido `on_primary` de la
/// variante primaria. En cualquier otro caso es transparente (misma marca fija
/// de siempre, solo cambia el color).
fn marker_color(theme: &Theme, checked: bool, disabled: bool) -> [f32; 4] {
    if checked && !disabled {
        StyleResolver::new(theme, Variant::Primary, ControlState::Normal)
            .resolve_content()
            .to_array()
    } else {
        TRANSPARENT
    }
}

/// Handle explícito de un checkbox montado.
///
/// ⚠️ NO es RAII del nodo: el dueño es el [`Scope`]. Soltar el handle no
/// desmonta nada; `scope.dismount(&mut tree)` sí. Tras el dismount las
/// operaciones mutadoras del handle son no-ops silenciosas.
pub struct CheckboxHandle {
    /// Id de la casilla raíz (el nodo que recibe el click/hover).
    id: WidgetId,
    /// Árbol donde se montó el control (contrato 2D.0 §5.5).
    tree: TreeId,
    /// Texto visible de la etiqueta (nombre accesible en `describe_semantics`).
    label: String,
    /// Id de la etiqueta (informativo; la etiqueta es un nodo de texto hijo).
    #[allow(dead_code)]
    _label_id: WidgetId,
    /// Id del nodo de la casilla (fondo checked/unchecked).
    box_id: WidgetId,
    /// Id del nodo marcador (color checked/invisible).
    marker_id: WidgetId,
    /// Segundo trazo del checkmark, comparte el mismo color reactivo.
    marker_secondary_id: WidgetId,
    /// Override visual de la marca, compartido con el binding reactivo.
    check_color: Arc<Mutex<Option<[f32; 4]>>>,
    /// Señal evaluada: externa en controlled, interna en no controlado.
    value: Signal<bool>,
    /// Señal interna del control; `Some` solo en no controlado.
    internal: Option<Signal<bool>>,
    /// Flag compartido con los handlers: `true` bloquea click/toggle.
    disabled: Arc<AtomicBool>,
    /// Tema capturado del contexto al montar (fallback `Theme::light`).
    theme: Theme,
    /// Ruta única de `on_change` (compartida con el handler de click).
    on_change: ChangeSlot,
    /// `false` tras el cleanup del scope: el handle queda inerte.
    alive: Rc<Cell<bool>>,
    /// Ids de los listeners `Component` del control (ya registrados en el
    /// `scope`, que los libera en `dismount`). Se retienen para que los tests
    /// puedan verificar `has_listener` tras el desmonte (el engine no expone
    /// ninguna enumeración de ids); el control no los reemplaza dinámicamente.
    #[cfg_attr(not(test), allow(dead_code))]
    listeners: Vec<ListenerId>,
}

impl TreeHandle for CheckboxHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl CheckboxHandle {
    /// Identidad de árbol que trata un handle muerto como no-op sin
    /// diagnóstico: un handle muerto acepta cualquier árbol en silencio.
    fn tree_matches(&self, tree: &WidgetTree) -> bool {
        if !self.alive.get() {
            return false;
        }
        same_tree(self.tree, tree)
    }

    /// Id de la casilla (nodo raíz del control).
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Valor actual: en controlled lee la señal EXTERNA; en no controlado la
    /// señal interna del control.
    #[must_use]
    pub fn is_checked(&self) -> bool {
        match &self.internal {
            Some(internal) => internal.get(),
            None => self.value.get(),
        }
    }

    /// Alterna el valor por la MISMA ruta que el click: respeta `disabled`,
    /// escribe la señal y notifica `on_change` si hubo cambio efectivo.
    ///
    /// No escribe el visual directamente: el binding señal→paint lo hará al
    /// drenar el engine.
    pub fn toggle(&mut self) {
        if !self.alive.get() {
            return;
        }
        perform_toggle(&self.value, &self.disabled, &self.on_change);
    }

    /// Activa/desactiva el control (paint-only + bloqueo de interacción).
    ///
    /// `disabled = true` pinta el estado deshabilitado y hace que click y
    /// `toggle()` no escriban la señal ni notifiquen. Re-habilitar restaura
    /// el paint correspondiente al valor vigente. No-op tras el dismount.
    pub fn set_disabled(&mut self, tree: &mut WidgetTree, disabled: bool) {
        if !self.tree_matches(tree) || !self.alive.get() || !tree.contains(self.id) {
            return;
        }
        self.disabled.store(disabled, Ordering::Relaxed);
        let checked = self.value.get();
        if tree.contains(self.box_id) {
            tree.set_paint(
                self.box_id,
                Paint::Solid {
                    color: box_color(&self.theme, checked, disabled, false),
                },
            );
        }
        if tree.contains(self.marker_id) {
            tree.set_paint(
                self.marker_id,
                Paint::Solid {
                    color: self
                        .check_color
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .to_owned()
                        .unwrap_or_else(|| marker_color(&self.theme, checked, disabled)),
                },
            );
        }
        if tree.contains(self.marker_secondary_id) {
            tree.set_paint(
                self.marker_secondary_id,
                Paint::Solid {
                    color: self
                        .check_color
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .to_owned()
                        .unwrap_or_else(|| marker_color(&self.theme, checked, disabled)),
                },
            );
        }
    }

    /// Cambia el color de la marca sin reemplazar el checkbox. `None`
    /// restaura el color dinámico del tema.
    pub fn set_check_color(&mut self, tree: &mut WidgetTree, color: Option<[f32; 4]>) {
        if !self.tree_matches(tree) || !tree.contains(self.marker_id) {
            return;
        }
        *self
            .check_color
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = color;
        tree.set_paint(
            self.marker_id,
            Paint::Solid {
                color: color.unwrap_or_else(|| {
                    marker_color(
                        &self.theme,
                        self.is_checked(),
                        self.disabled.load(Ordering::Relaxed),
                    )
                }),
            },
        );
        if tree.contains(self.marker_secondary_id) {
            tree.set_paint(
                self.marker_secondary_id,
                Paint::Solid {
                    color: color.unwrap_or_else(|| {
                        marker_color(
                            &self.theme,
                            self.is_checked(),
                            self.disabled.load(Ordering::Relaxed),
                        )
                    }),
                },
            );
        }
    }

    /// Cambia el nombre accesible sin mostrar texto adicional junto a la
    /// casilla. Útil cuando la fila completa ya contiene el texto descriptivo.
    pub fn set_accessible_label(&mut self, label: impl Into<String>) {
        if self.alive.get() {
            self.label = label.into();
        }
    }

    /// Instala/actualiza la descripción accesible del checkbox en `store`.
    ///
    /// Rol [`SemanticRole::Checkbox`], nombre accesible = label visible,
    /// [`SemanticInfo::with_checked`] con el valor actual y
    /// [`SemanticInfo::with_disabled`] con el flag vigente. No-op tras el
    /// cleanup del scope.
    ///
    /// v1 sin auto-sync: el control no escribe el store al cambiar de valor
    /// (ni por click/toggle ni por un `set` externo de la señal). El llamador
    /// refresca llamando de nuevo a este método (ver "Accesibilidad" en la doc
    /// del módulo).
    pub fn describe_semantics(&mut self, store: &mut SemanticStore) {
        if !self.alive.get() {
            return;
        }
        let info = SemanticInfo::new(SemanticRole::Checkbox, self.label.as_str())
            .with_checked(self.is_checked())
            .with_disabled(self.disabled.load(Ordering::Relaxed));
        store.set_semantic(self.id, info);
    }
}

/// Monta un checkbox CONTROLADO: el valor vive en `value`, un
/// [`Signal<bool>`] del llamador que es la fuente de verdad externa.
///
/// El control solo escribe esa señal (click y `toggle`); el estado visual
/// sigue a la señal por binding y NUNCA es escrito por el click. Ver la tabla
/// de contrato en la doc del módulo.
///
/// `ctx` provee el [`Theme`] del control (fallback `Theme::light`, ver la doc
/// del módulo).
#[must_use]
pub fn mount_checkbox_controlled(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    label: &str,
    value: &Signal<bool>,
    on_change: Option<Box<dyn FnMut(bool) + 'static>>,
) -> CheckboxHandle {
    mount_checkbox(
        tree,
        scope,
        ctx,
        parent,
        label,
        value.clone(),
        None,
        on_change,
    )
}

/// Monta un checkbox NO CONTROLADO: el estado vive en una [`Signal<bool>`]
/// privada del control, inicializada con `initial`.
///
/// El click y [`CheckboxHandle::toggle`] escriben esa señal interna; el visual
/// sigue a la señal por binding, igual que en la variante controlada.
#[must_use]
pub fn mount_checkbox_uncontrolled(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    label: &str,
    initial: bool,
    on_change: Option<Box<dyn FnMut(bool) + 'static>>,
) -> CheckboxHandle {
    let internal = Signal::new(initial);
    mount_checkbox(
        tree,
        scope,
        ctx,
        parent,
        label,
        internal.clone(),
        Some(internal),
        on_change,
    )
}

/// Ruta común de montaje: crea el subárbol, conecta el binding del visual y
/// registra click/hover sobre la misma fuente de señal.
#[allow(clippy::too_many_arguments)]
fn mount_checkbox(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    label: &str,
    value: Signal<bool>,
    internal: Option<Signal<bool>>,
    on_change: Option<Box<dyn FnMut(bool) + 'static>>,
) -> CheckboxHandle {
    let theme = ctx.resolve::<Theme>().unwrap_or_else(|_| Theme::light());
    let checked = value.get();
    let disabled = Arc::new(AtomicBool::new(false));
    let check_color = Arc::new(Mutex::new(None));
    let changes: ChangeSlot = Rc::new(RefCell::new(on_change));
    let alive = Rc::new(Cell::new(true));

    match scope.bind(tree) {
        Ok(()) => {}
        Err(crate::scope::ScopeBindError::Disposed) => {
            // Caso legítimo 2A/2B: scope terminal; handle muerto sin nodos.
            return CheckboxHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                label: label.to_owned(),
                _label_id: WidgetId::dangling(),
                box_id: WidgetId::dangling(),
                marker_id: WidgetId::dangling(),
                marker_secondary_id: WidgetId::dangling(),
                check_color: Arc::clone(&check_color),
                value,
                internal,
                disabled,
                theme,
                on_change: changes,
                alive: Rc::new(Cell::new(false)),
                listeners: Vec::new(),
            };
        }
        Err(crate::scope::ScopeBindError::TreeMismatch { .. }) => {
            debug_assert!(false, "mount_checkbox: el scope pertenece a otro árbol");
            return CheckboxHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                label: label.to_owned(),
                _label_id: WidgetId::dangling(),
                box_id: WidgetId::dangling(),
                marker_id: WidgetId::dangling(),
                marker_secondary_id: WidgetId::dangling(),
                check_color: Arc::clone(&check_color),
                value,
                internal,
                disabled,
                theme,
                on_change: changes,
                alive: Rc::new(Cell::new(false)),
                listeners: Vec::new(),
            };
        }
    }

    // --- Subárbol visual -------------------------------------------------
    let outer_style = Style {
        display: Display::Flex,
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::CENTER,
        gap: Size {
            width: length(LABEL_GAP),
            height: length(0.0),
        },
        ..Style::default()
    };
    let box_style = Style {
        display: Display::Flex,
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::CENTER,
        justify_content: JustifyContent::CENTER,
        flex_shrink: 0.0,
        size: Size {
            width: length(BOX_SIZE),
            height: length(BOX_SIZE),
        },
        ..Style::default()
    };
    let marker_style = Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(1.5),
            top: length(3.0),
            right: auto(),
            bottom: auto(),
        },
        flex_shrink: 0.0,
        size: Size {
            width: length(3.0),
            height: length(5.0),
        },
        ..Style::default()
    };
    let marker_secondary_style = Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(5.0),
            top: length(1.0),
            right: auto(),
            bottom: auto(),
        },
        flex_shrink: 0.0,
        size: Size {
            width: length(3.0),
            height: length(8.0),
        },
        ..Style::default()
    };

    let outer = mount_container(tree, scope, parent, ContainerProps::new(outer_style));
    let outer_id = outer.id();
    // La raíz es el único destino de foco; los hijos nacen `NONE`.
    tree.set_focusable(outer_id, true);

    let box_node = mount_container(
        tree,
        scope,
        Some(outer_id),
        ContainerProps {
            style: box_style,
            paint: Paint::Solid {
                color: box_color(&theme, checked, false, false),
            },
            corner_radius: BOX_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    );
    let box_id = box_node.id();

    let marker_node = mount_container(
        tree,
        scope,
        Some(box_id),
        ContainerProps {
            style: marker_style,
            paint: Paint::Solid {
                color: marker_color(&theme, checked, false),
            },
            corner_radius: MARK_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    );
    let marker_id = marker_node.id();
    tree.set_rotate(marker_id, 45.0);

    let marker_secondary_node = mount_container(
        tree,
        scope,
        Some(box_id),
        ContainerProps {
            style: marker_secondary_style,
            paint: Paint::Solid {
                color: marker_color(&theme, checked, false),
            },
            corner_radius: MARK_RADIUS,
            border: None,
            children: Vec::new(),
            scroll: None,
        },
    );
    let marker_secondary_id = marker_secondary_node.id();
    tree.set_rotate(marker_secondary_id, -45.0);
    box_node.set_children(tree, &[marker_id, marker_secondary_id]);

    let label_node = mount_text(
        tree,
        scope,
        Some(outer_id),
        label,
        Style::default(),
        text_paint(label, LABEL_FONT_SIZE, theme.on_surface.to_array()),
    );
    let label_id = label_node.id();

    outer.set_children(tree, &[box_id, label_id]);

    // Los hijos nacen con `FocusPolicy::NONE`: el único destino de `Tab` es la
    // raíz del control (ver "Teclado y foco" en la doc del módulo).

    // --- Binding señal → paint (fuente única del visual) -----------------
    let bg_signal = Signal::new(box_color(&theme, checked, false, false));
    let marker_signal = Signal::new(marker_color(&theme, checked, false));

    let bg_binding = bind_background(tree, box_id, &bg_signal);
    let marker_binding = bind_background(tree, marker_id, &marker_signal);
    let marker_secondary_binding = bind_background(tree, marker_secondary_id, &marker_signal);
    scope.on_cleanup(move || {
        let _ = bg_binding.cancel();
        let _ = marker_binding.cancel();
        let _ = marker_secondary_binding.cancel();
    });

    // Sincronización `Signal<bool>` → señales visuales. El callback es
    // `Send` (requisito de `subscribe`) y por eso NO ejecuta `on_change`:
    // solo proyecta el valor en las señales de color.
    let sync_disabled = Arc::clone(&disabled);
    let sync_bg = bg_signal.clone();
    let sync_marker = marker_signal.clone();
    let sync_theme = theme.clone();
    let sync_check_color = Arc::clone(&check_color);
    scope.own_subscription(value.subscribe(move |checked: &bool| {
        let off = sync_disabled.load(Ordering::Relaxed);
        let _ = sync_bg.set(box_color(&sync_theme, *checked, off, false));
        let marker = sync_check_color
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .to_owned()
            .unwrap_or_else(|| marker_color(&sync_theme, *checked, off));
        let _ = sync_marker.set(marker);
    }));

    // --- Interacción (paint-only en hover; click solo toca la señal) -----
    // Todos los comportamientos esenciales son listeners `Component`
    // registrados en el scope: los slots `set_on_*` quedan libres para el
    // usuario sin desactivar el control.
    let mut listeners = Vec::with_capacity(4);

    let click_value = value.clone();
    let click_disabled = Arc::clone(&disabled);
    let click_changes = Rc::clone(&changes);
    let listener = tree.add_click_listener_with_phase(
        outer_id,
        ListenerPhase::Component,
        Box::new(move |_tree, _id| {
            perform_toggle(&click_value, &click_disabled, &click_changes);
        }),
    );
    listeners.push(scope.own_listener(listener));

    // Teclado: `Enter`/`Space` siguen EXACTAMENTE la ruta del click. La tecla
    // se consume con foco aunque `disabled` bloquee el cambio (no se filtra).
    // Handler `Component` CONSUMIDOR: el slot `set_on_key` del usuario no ve
    // las teclas consumidas.
    let key_value = value.clone();
    let key_disabled = Arc::clone(&disabled);
    let key_changes = Rc::clone(&changes);
    let key_id = outer_id;
    let listener = tree.add_key_handler(
        outer_id,
        Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| -> bool {
            let is_toggle = matches!(info.key, EngineKey::Enter | EngineKey::Character(' '));
            if !is_toggle {
                return false;
            }
            if tree.focused() != Some(key_id) {
                return false;
            }
            if key_disabled.load(Ordering::Relaxed) {
                return true;
            }
            perform_toggle(&key_value, &key_disabled, &key_changes);
            true
        }),
    );
    listeners.push(scope.own_listener(listener));

    let hover_disabled = Arc::clone(&disabled);
    let hover_value = value.clone();
    let hover_box = box_id;
    let hover_theme = theme.clone();
    let listener = tree.add_hover_enter_listener_with_phase(
        outer_id,
        ListenerPhase::Component,
        Box::new(move |tree, _id| {
            if hover_disabled.load(Ordering::Relaxed) {
                return;
            }
            if tree.contains(hover_box) {
                tree.set_paint(
                    hover_box,
                    Paint::Solid {
                        color: box_color(&hover_theme, hover_value.get(), false, true),
                    },
                );
            }
        }),
    );
    listeners.push(scope.own_listener(listener));

    let leave_disabled = Arc::clone(&disabled);
    let leave_value = value.clone();
    let leave_box = box_id;
    let leave_theme = theme.clone();
    let listener = tree.add_hover_leave_listener_with_phase(
        outer_id,
        ListenerPhase::Component,
        Box::new(move |tree, _id| {
            if leave_disabled.load(Ordering::Relaxed) {
                return;
            }
            if tree.contains(leave_box) {
                tree.set_paint(
                    leave_box,
                    Paint::Solid {
                        color: box_color(&leave_theme, leave_value.get(), false, false),
                    },
                );
            }
        }),
    );
    listeners.push(scope.own_listener(listener));

    // El handle queda inerte tras el cleanup del scope.
    let alive_cleanup = Rc::clone(&alive);
    scope.on_cleanup(move || alive_cleanup.set(false));

    CheckboxHandle {
        id: outer_id,
        tree: tree.id(),
        label: label.to_owned(),
        _label_id: label_id,
        box_id,
        marker_id,
        marker_secondary_id,
        check_color,
        value,
        internal,
        disabled,
        theme,
        on_change: changes,
        alive,
        listeners,
    }
}

/// Ruta ÚNICA de cambio de valor: click y `toggle()` pasan por aquí.
///
/// * `disabled` → no-op absoluto: ni escribe la señal ni notifica.
/// * Escribe `!actual` solo si cambia (siempre cambia en un toggle válido).
/// * Notifica `on_change` con el valor NUEVO tras el `set` efectivo.
fn perform_toggle(value: &Signal<bool>, disabled: &Arc<AtomicBool>, on_change: &ChangeSlot) {
    if disabled.load(Ordering::Relaxed) {
        return;
    }
    let next = !value.get();
    if value.set(next) {
        notify_change(on_change, next);
    }
}

/// Ejecuta `on_change` sin mantener el `RefCell` prestado durante el callback
/// (`take`/restore): un callback que reentre en el control no provoca un
/// doble `borrow_mut`; en la reentrada el slot está temporalmente vacío.
fn notify_change(on_change: &ChangeSlot, value: bool) {
    let mut slot = on_change.borrow_mut().take();
    if let Some(callback) = slot.as_mut() {
        callback(value);
    }
    *on_change.borrow_mut() = slot;
}

// ---------------------------------------------------------------------------
// Tests (CPU puro: WidgetTree + hub reactivo por defecto). Los tests que usan
// señales y drenan el hub comparten `TEST_LOCK` del crate (ver
// `crate::test_support`), igual que `compose` y `scope`.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use engine::keyboard::KeyModifiers;
    use engine::scene::Scene;
    use engine::state::{StateRuntime, drain_ui};
    use engine::taffy::prelude::Size;
    use engine::tree::FocusDirection;

    use super::*;

    /// Lock global de los tests que tocan el hub reactivo por defecto.
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_support::lock_hub()
    }

    /// Viewport lógica de los tests de layout.
    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 800.0,
        }
    }

    /// Raíz de prueba (contenedor invisible).
    fn root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, Style::default(), Paint::None)
    }

    /// Agota el drenaje: la cadena `señal fuente → señales visuales →
    /// binding → paint` puede necesitar más de un lote de notificaciones.
    fn flush(runtime: &StateRuntime, tree: &mut WidgetTree) {
        for _ in 0..8 {
            if !drain_ui(runtime, tree) {
                return;
            }
        }
        panic!("el drenaje no convergió en 8 lotes");
    }

    /// Color de un `Paint::Solid` (paniquea si el paint es de otra variante).
    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color, .. } => *color,
            other => panic!("se esperaba Paint::Solid, obtuve {other:?}"),
        }
    }

    /// Pulsación neutralizada, sin modificadores.
    fn key(key: EngineKey) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers::default(),
        }
    }

    /// 1. Click en un checkbox no controlado: invierte `is_checked` y
    ///    `on_change` recibe el valor NUEVO.
    #[test]
    fn uncontrolled_click_toggles() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let changes = Rc::new(RefCell::new(Vec::<bool>::new()));

        let log = Rc::clone(&changes);
        let handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Acepto los términos",
            false,
            Some(Box::new(move |value| log.borrow_mut().push(value))),
        );

        assert!(!handle.is_checked());
        tree.invoke_on_click(handle.id());

        assert!(handle.is_checked(), "el click invierte el valor");
        assert_eq!(
            *changes.borrow(),
            vec![true],
            "on_change recibe el nuevo valor"
        );
    }

    /// 2. En controlled, un `set` EXTERNO del llamador mueve el valor y el
    ///    visual (paint del box) se actualiza por el binding.
    #[test]
    fn controlled_external_change_updates_visual() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let runtime = StateRuntime::new();

        let value = Signal::new(false);
        let handle = mount_checkbox_controlled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Notificaciones",
            &value,
            None,
        );

        // Sin `provide`, el control usa `Theme::light` (fallback documentado).
        let theme = Theme::light();
        assert_eq!(
            solid_color(&tree, handle.box_id),
            box_color(&theme, false, false, false),
            "arranca unchecked"
        );

        // Escritura EXTERNA: el control no participa.
        assert!(value.set(true));
        flush(&runtime, &mut tree);

        assert!(handle.is_checked());
        assert_eq!(
            solid_color(&tree, handle.box_id),
            box_color(&theme, true, false, false),
            "el binding pinta el estado de la señal externa"
        );
    }

    /// 3. En controlled, el click SOLO escribe la señal externa: el visual no
    ///    se toca hasta que el binding drena (el control no pinta por su
    ///    cuenta).
    #[test]
    fn controlled_click_writes_signal_not_visual() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();

        let value = Signal::new(false);
        let handle = mount_checkbox_controlled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Modo oscuro",
            &value,
            None,
        );
        let box_before = solid_color(&tree, handle.box_id);
        let marker_before = solid_color(&tree, handle.marker_id);

        tree.invoke_on_click(handle.id());

        assert!(
            value.get(),
            "la señal externa es lo único que escribe el click"
        );
        assert_eq!(
            solid_color(&tree, handle.box_id),
            box_before,
            "el visual del box no se escribe desde el click"
        );
        assert_eq!(
            solid_color(&tree, handle.marker_id),
            marker_before,
            "el marcador no se escribe desde el click"
        );
    }

    /// 4. `disabled`: el click no cambia la señal, `on_change` no corre y
    ///    `toggle()` es no-op.
    #[test]
    fn disabled_blocks_toggle() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let changes = Rc::new(RefCell::new(Vec::<bool>::new()));

        let log = Rc::clone(&changes);
        let mut handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Deshabilitado",
            false,
            Some(Box::new(move |value| log.borrow_mut().push(value))),
        );

        handle.set_disabled(&mut tree, true);
        tree.invoke_on_click(handle.id());
        handle.toggle();

        assert!(!handle.is_checked(), "el valor no cambió");
        assert!(changes.borrow().is_empty(), "on_change no corrió");
    }

    /// 5. `toggle()` y click comparten ruta: ambos notifican `on_change` y el
    ///    contador de cambios es idéntico.
    #[test]
    fn toggle_is_same_route_as_click() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let changes = Rc::new(RefCell::new(Vec::<bool>::new()));

        let log = Rc::clone(&changes);
        let mut handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Misma ruta",
            false,
            Some(Box::new(move |value| log.borrow_mut().push(value))),
        );

        handle.toggle();
        tree.invoke_on_click(handle.id());

        assert_eq!(
            *changes.borrow(),
            vec![true, false],
            "toggle y click producen dos cambios equivalentes"
        );
    }

    /// 6. Los cambios de estado son paint-only: tras un toggle completo,
    ///    `needs_layout` sigue en `false` y solo la escena queda sucia.
    #[test]
    fn paint_only_state_changes() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let runtime = StateRuntime::new();

        let mut handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Paint only",
            false,
            None,
        );

        // Baseline limpio: layout computado y escena construida.
        tree.compute_layout(root, viewport());
        let mut scene = Scene::new();
        tree.build_scene(&mut scene);
        assert!(!tree.needs_layout(viewport()));
        assert!(!tree.needs_scene());

        handle.toggle();
        flush(&runtime, &mut tree);

        assert!(
            !tree.needs_layout(viewport()),
            "cambiar el estado no invalida layout"
        );
        assert!(tree.needs_scene(), "solo la escena se re-empaqueta");
    }

    /// 7. `Enter` y `Space` alternan el valor cuando la casilla tiene foco, por
    ///    la MISMA ruta que el click (`on_change` se notifica una vez).
    #[test]
    fn enter_and_space_toggle_checkbox() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let changes = Rc::new(RefCell::new(Vec::<bool>::new()));

        let log = Rc::clone(&changes);
        let handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Teclado",
            false,
            Some(Box::new(move |value| log.borrow_mut().push(value))),
        );
        let id = handle.id();
        tree.set_focus(Some(id));

        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Enter)),
            "Enter se consume con foco"
        );
        assert!(handle.is_checked(), "Enter alterna a checked");
        assert_eq!(*changes.borrow(), vec![true]);

        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Character(' '))),
            "Space se consume con foco (Character(' ') en el engine)"
        );
        assert!(!handle.is_checked(), "Space vuelve a unchecked");
        assert_eq!(*changes.borrow(), vec![true, false]);

        // Sin foco la tecla no se consume ni alterna.
        tree.set_focus(None);
        assert!(
            !tree.invoke_on_key(id, &key(EngineKey::Enter)),
            "sin foco la tecla no se consume"
        );
        assert!(!handle.is_checked());
    }

    /// 8. El texto de la etiqueta (decorativo) no entra en el orden de `Tab`:
    ///    `focus_next` nunca lo devuelve; el vecino enfocable sí.
    #[test]
    fn checkbox_label_not_focusable() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();

        let handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Etiqueta decorativa",
            false,
            None,
        );
        let label = handle._label_id;
        let outer = handle.id();
        // Vecino enfocable FUERA del checkbox, para comprobar que el recorrido
        // sí visita nodos enfocables.
        let sibling = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(sibling, true);

        tree.set_focus(Some(outer));
        let mut seen = Vec::new();
        for _ in 0..16 {
            let Some(id) = tree.focus_next(FocusDirection::Forward, Some(root)) else {
                break;
            };
            assert_ne!(id, label, "la etiqueta decorativa nunca recibe foco");
            if seen.contains(&id) {
                break;
            }
            seen.push(id);
            tree.set_focus(Some(id));
        }
        assert!(
            seen.contains(&sibling),
            "el vecino enfocable sí entra en el orden de Tab"
        );
    }

    /// 9. Semántica declarativa: rol Checkbox, label, `checked` y `disabled`.
    ///    Re-describir tras toggle/disabled refresca el store (v1 sin
    ///    auto-sync).
    #[test]
    fn checkbox_semantics_role_label_checked_disabled() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();

        let mut handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Acepto los términos",
            false,
            None,
        );
        let id = handle.id();
        let mut store = SemanticStore::default();
        handle.describe_semantics(&mut store);

        let info = match store.semantic(id) {
            Some(info) => info,
            None => panic!("describe_semantics debió insertar la info del checkbox"),
        };
        assert!(matches!(info.role, SemanticRole::Checkbox), "rol Checkbox");
        assert_eq!(info.label, "Acepto los términos");
        assert!(matches!(info.checked, Some(false)), "arranca unchecked");
        assert!(!info.disabled, "habilitado por defecto");

        handle.toggle();
        handle.set_disabled(&mut tree, true);
        handle.describe_semantics(&mut store);

        let info = match store.semantic(id) {
            Some(info) => info,
            None => panic!("la descripción sigue instalada"),
        };
        assert!(matches!(info.checked, Some(true)), "refleja el valor nuevo");
        assert!(info.disabled, "refleja el disabled actual");
    }

    /// 10. La casilla UNCHECKED no se confunde con el fondo: su color difiere
    ///     de `surface` en claro y oscuro, y también del estado checked (bug QA:
    ///     casilla blanca sobre fila surface era invisible).
    #[test]
    fn unchecked_box_contrasts_with_surface() {
        for theme in [Theme::light(), Theme::dark()] {
            let unchecked = box_color(&theme, false, false, false);
            let checked = box_color(&theme, true, false, false);
            assert_ne!(
                unchecked,
                theme.surface.to_array(),
                "unchecked debe distinguirse del fondo de la fila (surface)"
            );
            assert_ne!(
                unchecked, checked,
                "checked y unchecked deben ser distinguibles"
            );
        }
    }

    /// 11. U3b-2: los slots `set_on_click`/`set_on_key` del usuario NO pisan el
    ///     control: el checkbox alterna y el click del usuario corre; las
    ///     teclas consumidas por el control no llegan al slot `on_key`.
    #[test]
    fn control_listener_user_slots_keep_checkbox_working() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();

        let handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Slots libres",
            false,
            None,
        );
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
        assert!(handle.is_checked(), "el click sigue alternando el control");
        assert_eq!(
            user_clicks.get(),
            1,
            "el handler de click del usuario corre"
        );

        tree.set_focus(Some(id));
        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Enter)),
            "Enter se consume por el listener Component"
        );
        assert!(!handle.is_checked(), "Enter sigue alternando el control");
        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Character(' '))),
            "Space se consume por el listener Component"
        );
        assert!(handle.is_checked(), "Space sigue alternando el control");
        assert_eq!(
            user_keys.get(),
            0,
            "las teclas consumidas por el control no llegan al slot on_key del usuario"
        );
    }

    /// 12. U3b-2: un `set_on_hover_enter` del usuario no rompe el estado hover
    ///     del control: ambos corren y el box recibe el color de hover.
    #[test]
    fn control_listener_user_hover_does_not_break_checkbox_state() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();

        let handle =
            mount_checkbox_uncontrolled(&mut tree, &scope, &ctx, Some(root), "Hover", false, None);
        let id = handle.id();
        let theme = Theme::light();
        let normal = box_color(&theme, false, false, false);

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
        assert_eq!(
            solid_color(&tree, handle.box_id),
            box_color(&theme, false, false, true),
            "el control sigue aplicando su estado hover"
        );

        tree.invoke_on_hover_leave(id);
        assert_eq!(
            solid_color(&tree, handle.box_id),
            normal,
            "el leave del control restaura el color base"
        );
    }

    /// 13. U3b-2: desmontar el scope libera TODOS los listeners del control
    ///     (`has_listener == false`), no solo sus nodos.
    #[test]
    fn control_listener_scope_dismount_releases_checkbox_listeners() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();

        let handle = mount_checkbox_uncontrolled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            "Desmonte",
            false,
            None,
        );
        let listeners = handle.listeners.clone();
        assert_eq!(listeners.len(), 4, "click, key y hover enter/leave");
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
