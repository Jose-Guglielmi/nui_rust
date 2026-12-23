//! Escenario compartido del ejemplo `canvas_editor`.
//!
//! Este módulo NO es una librería pública del motor: se incluye con `#[path]`
//! desde `examples/canvas_editor.rs` y desde los tests headless para que
//! el ejemplo y sus tests ejerciten exactamente la misma UI y los
//! mismos handlers.
//!
//! # Modelo, selección y proyección
//!
//! El estado de verdad del editor es el modelo de [`Element`] (clave
//! monotónica, posición, tamaño y color) más la selección y la sesión de drag.
//! Las coordenadas `pos` viven en el espacio lógico del canvas y la selección
//! se identifica por la `key` monotónica, NO por un `WidgetId`.
//!
//! `WidgetId` es solo la proyección del modelo sobre el [`WidgetTree`]: el
//! motor no conoce este modelo ni ofrece un tipo de "elemento de canvas"
//! editable. Por eso el mapeo `Element -> WidgetId` vive aquí, en el
//! consumidor, junto a los handlers. No se promete validez cruzada entre
//! árboles: cada id retenido se revalida con [`WidgetTree::contains`] antes de
//! tocar el árbol desde un callback que pueda sobrevivir a un borrado. Además
//! los handlers filtran por la `key` monotónica, así que una closure vieja
//! jamás puede operar sobre el elemento que ocupe el slot después.
//!
//! # Por qué widgets absolutos y no `Paint::Canvas`
//!
//! El `CanvasStore` del motor solo almacena segmentos de LÍNEA; no sirve como
//! modelo de rectángulos editables. Los elementos de este ejemplo se dibujan
//! como widgets ABSOLUTOS (`Paint::Solid`) dentro de un contenedor
//! `Position::Relative`, que es el containing block de sus coordenadas.
//!
//! # Estado compartido
//!
//! Los handlers comparten `Rc<RefCell<EditorState>>`: ownership compartido y
//! mutabilidad interior idiomática del hilo UI, sin `Arc`/`Mutex`. Ningún
//! préstamo de `RefCell` se mantiene mientras se invoca un callback del árbol:
//! se copia lo necesario y se suelta el préstamo antes de `set_paint`,
//! `set_style`, `set_focus` o `remove`.
//!
//! # Historial (undo/redo)
//!
//! Los snapshots guardan SOLO datos del documento (key, posición, tamaño,
//! color y selección), nunca `WidgetId`. Aplicar un snapshot hace diff por
//! `key`: los elementos vivos conservan su widget, los que faltan se recrean
//! con un `WidgetId` NUEVO y callbacks nuevos, y `set_children` restaura el
//! orden exacto (z-order). `next_key` NO rebobina: una key borrada y
//! restaurada conserva su valor lógico, pero las altas nuevas siguen siendo
//! monotónicas.
//!
//! Solo crear/borrar confirmados y un drag confirmado con posición final
//! distinta de la base registran una entrada. Selección, no-ops, `Moved` sin
//! `Ended`, `Cancelled` y un `Ended` que vuelve a la base no escriben en el
//! historial ni limpian el redo. Cualquier acción (crear/borrar/undo/redo o
//! cambio de selección) durante un drag cancela y REVIERTE el gesto antes de
//! operar; el snapshot transitorio se descarta y un `Ended`/`Moved` tardío no
//! puede escribir. Así nunca se guardan posiciones parciales.
//!
//! # Atajos de teclado
//!
//! El motor no tiene handler global: cada blanco realmente enfocable (canvas,
//! botones y elementos) instala el MISMO handler de atajos. Cmd/Ctrl+Z y
//! Cmd/Ctrl+Shift+Z se atienden con `EngineKey::Character` case-insensitive y
//! sin Alt. `Delete` borra solo la selección. Root/toolbar/labels/spacer y las
//! etiquetas de los botones se marcan no enfocables.
//!
//! LÍMITE: `KeyboardState::key_info` deriva `Character` del primer char de
//! `event.text`; en plataformas/eventos donde una combinación con modificador
//! llega sin texto (`EngineKey::Other`) el atajo no se detecta. No se toca el
//! core para resolverlo ni se promete input multiplataforma no probado.
//!
//! # Alcance
//!
//! Es una DEMOSTRACIÓN de consumidor, no un editor de producción. No incluye
//! resize manual, persistencia, slides, texto, multiselección, z-order de UI
//! ni ninguna feature nueva del motor.

// El módulo se comparte entre el example y el test: algunas utilidades solo
// las consume el test, y el example no debe avisar de dead_code.
#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;

use engine::color::srgb_rgba_from_hex;
use engine::keyboard::{EngineKey, KeyInfo};
use engine::taffy::prelude::{
    AlignItems, FlexDirection, JustifyContent, Position, Rect, Size, Style, auto, length, percent,
    zero,
};
use engine::tree::{Paint, WidgetId, WidgetTree};
use engine::{DragInfo, DragPhase};

/// Título de la ventana del ejemplo.
pub const TITLE: &str = "Canvas editor";

/// Viewport lógica con la que se computa el layout en el escenario headless.
pub const VIEWPORT: Size<f32> = Size {
    width: 1024.0,
    height: 640.0,
};

const BACKGROUND_RGB: u32 = 0x1A_1A_2E;
const TOOLBAR_RGB: u32 = 0x16_21_3E;
const CANVAS_RGB: u32 = 0x12_1A_30;
const TEXT_RGB: u32 = 0xE8_E8_F0;
const MUTED_RGB: u32 = 0x9A_A0_B5;
const ON_ACCENT_RGB: u32 = 0x14_14_2A;
const NEW_RGB: u32 = 0x2E_86_AB;
const DELETE_RGB: u32 = 0xE9_45_60;
const HISTORY_RGB: u32 = 0x4A_5B_9A;
const ELEMENT_COLORS: [u32; 4] = [0x4E_A8_DE, 0xFF_D1_66, 0x06_D6_A0, 0xE9_45_60];

const TOOLBAR_HEIGHT: f32 = 48.0;
const TOOLBAR_PADDING: f32 = 12.0;
const TOOLBAR_GAP: f32 = 8.0;
const BUTTON_WIDTH: f32 = 84.0;
const BUTTON_HEIGHT: f32 = 30.0;
const BUTTON_RADIUS: f32 = 6.0;
const CANVAS_MARGIN: f32 = 12.0;
const CANVAS_RADIUS: f32 = 12.0;

const ELEMENT_SIZE: [f32; 2] = [120.0, 80.0];
const ELEMENT_RADIUS: f32 = 8.0;
const SELECTED_RADIUS: f32 = 12.0;
const SPAWN_ORIGIN: [f32; 2] = [24.0, 24.0];
const SPAWN_STEP: [f32; 2] = [150.0, 110.0];
const SPAWN_COLUMNS: usize = 4;
const SPAWN_ROWS: usize = 3;

const STATUS_FONT_SIZE: f32 = 13.0;
const HELP_FONT_SIZE: f32 = 12.0;
const HELP_TEXT: &str = "Click: sel. · Drag: mueve · Supr: borra · Cmd/Ctrl+Z: deshacer";
const SELECTION_MIX: f32 = 0.28;

/// Elemento del modelo editable.
///
/// `key` es monotónica (nunca se reutiliza), `pos`/`size`/`color` son el
/// modelo en coordenadas del canvas y `widget` es la proyección sobre el
/// árbol, propiedad del consumidor.
#[derive(Clone, Copy, Debug)]
pub struct Element {
    /// Clave monotónica del modelo; la selección se guarda por esta clave.
    pub key: u64,
    /// Widget que proyecta este elemento en el [`WidgetTree`] del consumidor.
    pub widget: WidgetId,
    /// Posición `[x, y]` en coordenadas lógicas del canvas.
    pub pos: [f32; 2],
    /// Tamaño `[ancho, alto]` en px lógicos.
    pub size: [f32; 2],
    /// Color RGBA sRGB `0.0..=1.0`.
    pub color: [f32; 4],
}

/// Proyección SIN `WidgetId` de un elemento para el historial.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ElementSnapshot {
    key: u64,
    pos: [f32; 2],
    size: [f32; 2],
    color: [f32; 4],
}

impl ElementSnapshot {
    fn from_element(element: &Element) -> Self {
        Self {
            key: element.key,
            pos: element.pos,
            size: element.size,
            color: element.color,
        }
    }
}

/// Snapshot completo del documento: elementos en orden de z + selección.
#[derive(Clone, Debug, PartialEq)]
struct DocumentSnapshot {
    elements: Vec<ElementSnapshot>,
    selected: Option<u64>,
}

/// Pilas de undo/redo. Cada entrada guarda el documento ANTERIOR a una acción
/// confirmada; el redo se invalida al ramificar con una acción nueva.
#[derive(Debug, Default)]
struct History {
    undo: Vec<DocumentSnapshot>,
    redo: Vec<DocumentSnapshot>,
}

/// Sesión de drag en curso: clave del elemento, posición capturada al
/// `Started` y snapshot del documento PRE movimiento (ya con la selección del
/// gesto). `base + total` se recalcula en cada `Moved`/`Ended`, sin acumular
/// deltas entre eventos. El snapshot transitorio solo se convierte en entrada
/// de historial si el `Ended` confirma una posición final distinta de `base`.
#[derive(Clone, Debug)]
struct DragSession {
    key: u64,
    base: [f32; 2],
    before: DocumentSnapshot,
}

/// Estado de verdad del editor (modelo + selección + drag + historial).
#[derive(Debug)]
struct EditorState {
    next_key: u64,
    elements: Vec<Element>,
    selected: Option<u64>,
    drag: Option<DragSession>,
    history: History,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            next_key: 1,
            elements: Vec::new(),
            selected: None,
            drag: None,
            history: History::default(),
        }
    }
}

/// Ids de los labels de estado que repintan los handlers.
#[derive(Clone, Copy)]
struct StatusLabels {
    count: WidgetId,
    selection: WidgetId,
}

/// Ids compartidos por todos los handlers de un escenario.
#[derive(Clone, Copy)]
struct ViewRefs {
    canvas: WidgetId,
    status: StatusLabels,
}

/// Editor de canvas mínimo, con su árbol y los handles que usan los tests.
pub struct CanvasEditor {
    /// Árbol retained del escenario.
    pub tree: WidgetTree,
    /// Raíz del árbol (columna toolbar + canvas).
    pub root: WidgetId,
    /// Contenedor relativo que hace de canvas.
    pub canvas: WidgetId,
    /// Botón que crea un elemento nuevo.
    pub new_button: WidgetId,
    /// Botón que deshace la última acción confirmada.
    pub undo_button: WidgetId,
    /// Botón que rehace la última acción deshecha.
    pub redo_button: WidgetId,
    /// Botón que borra la selección actual.
    pub delete_button: WidgetId,
    /// Label visible con el recuento de elementos.
    pub count_label: WidgetId,
    /// Label visible con la selección actual.
    pub selection_label: WidgetId,
    state: Rc<RefCell<EditorState>>,
}

/// Color de fondo de la ventana del ejemplo.
#[must_use]
pub fn clear_color() -> [f32; 4] {
    srgb_rgba_from_hex(BACKGROUND_RGB, 1.0)
}

/// Construye la UI del ejemplo sobre el árbol que entrega el motor.
///
/// Los handles se descartan: los handlers ya viven en el árbol y sus closures
/// comparten el estado del consumidor.
pub fn build_ui(tree: &mut WidgetTree) {
    let _handles = build_into(tree);
}

impl CanvasEditor {
    /// Construye un escenario headless completo, con su propio árbol vacío.
    #[must_use]
    pub fn new() -> Self {
        let mut tree = WidgetTree::new();
        let handles = build_into(&mut tree);
        Self {
            tree,
            root: handles.root,
            canvas: handles.canvas,
            new_button: handles.new_button,
            undo_button: handles.undo_button,
            redo_button: handles.redo_button,
            delete_button: handles.delete_button,
            count_label: handles.count_label,
            selection_label: handles.selection_label,
            state: handles.state,
        }
    }

    /// Computa el layout con la viewport de [`VIEWPORT`].
    pub fn compute_layout(&mut self) -> bool {
        self.compute_layout_with(VIEWPORT)
    }

    /// Computa el layout con una viewport explícita (tests de canvas pequeño).
    pub fn compute_layout_with(&mut self, viewport: Size<f32>) -> bool {
        let root = self.root;
        self.tree.compute_layout(root, viewport)
    }

    /// Copia del elemento con `key`, si sigue vivo en el modelo.
    #[must_use]
    pub fn element(&self, key: u64) -> Option<Element> {
        self.state
            .borrow()
            .elements
            .iter()
            .find(|element| element.key == key)
            .copied()
    }

    /// Clave del elemento seleccionado (`None` = sin selección).
    #[must_use]
    pub fn selected_key(&self) -> Option<u64> {
        self.state.borrow().selected
    }

    /// Número de elementos vivos en el modelo.
    #[must_use]
    pub fn element_count(&self) -> usize {
        self.state.borrow().elements.len()
    }

    /// Tamaño del canvas según el último layout computado.
    #[must_use]
    pub fn canvas_size(&self) -> Option<[f32; 2]> {
        canvas_layout_size(&self.tree, self.canvas)
    }
}

impl Default for CanvasEditor {
    fn default() -> Self {
        Self::new()
    }
}

struct Handles {
    root: WidgetId,
    canvas: WidgetId,
    new_button: WidgetId,
    undo_button: WidgetId,
    redo_button: WidgetId,
    delete_button: WidgetId,
    count_label: WidgetId,
    selection_label: WidgetId,
    state: Rc<RefCell<EditorState>>,
}

fn build_into(tree: &mut WidgetTree) -> Handles {
    let root = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::None,
    );
    // La raíz es solo layout: nunca un blanco de foco/teclado.
    tree.set_focusable(root, false);

    let toolbar = tree.create_widget(
        Some(root),
        Style {
            size: Size {
                width: percent(1.0),
                height: length(TOOLBAR_HEIGHT),
            },
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::CENTER,
            flex_shrink: 0.0,
            padding: Rect {
                left: length(TOOLBAR_PADDING),
                right: length(TOOLBAR_PADDING),
                top: zero(),
                bottom: zero(),
            },
            gap: Size {
                width: length(TOOLBAR_GAP),
                height: zero(),
            },
            ..Style::default()
        },
        solid(TOOLBAR_RGB),
    );
    tree.set_focusable(toolbar, false);

    let new_button = button(tree, toolbar, "Nuevo", NEW_RGB);
    let delete_button = button(tree, toolbar, "Borrar", DELETE_RGB);
    let undo_button = button(tree, toolbar, "Deshacer", HISTORY_RGB);
    let redo_button = button(tree, toolbar, "Rehacer", HISTORY_RGB);
    let count_label = toolbar_label(tree, toolbar, "Elementos: 0", TEXT_RGB, STATUS_FONT_SIZE);
    let selection_label = toolbar_label(tree, toolbar, "Selección: —", TEXT_RGB, STATUS_FONT_SIZE);
    tree.set_focusable(count_label, false);
    tree.set_focusable(selection_label, false);

    let spacer = tree.create_widget(Some(toolbar), flex_fill(), Paint::None);
    tree.set_focusable(spacer, false);
    let help = tree.create_widget(
        Some(toolbar),
        Style {
            flex_shrink: 0.0,
            ..Style::default()
        },
        text_paint(HELP_TEXT, HELP_FONT_SIZE, MUTED_RGB, None),
    );
    tree.set_focusable(help, false);

    let canvas = tree.create_widget(
        Some(root),
        Style {
            position: Position::Relative,
            margin: Rect {
                left: length(CANVAS_MARGIN),
                right: length(CANVAS_MARGIN),
                top: length(CANVAS_MARGIN),
                bottom: length(CANVAS_MARGIN),
            },
            ..flex_fill()
        },
        solid(CANVAS_RGB),
    );
    tree.set_corner_radius(canvas, CANVAS_RADIUS);
    // El canvas es blanco de foco/teclado (deshacer tras deseleccionar).
    tree.set_focusable(canvas, true);

    let state = Rc::new(RefCell::new(EditorState::default()));
    let view = ViewRefs {
        canvas,
        status: StatusLabels {
            count: count_label,
            selection: selection_label,
        },
    };

    let new_state = Rc::clone(&state);
    tree.set_on_click(
        new_button,
        Box::new(move |tree: &mut WidgetTree, target: WidgetId| {
            if target != new_button || !tree.contains(new_button) {
                return;
            }
            create_element(tree, &new_state, view);
        }),
    );

    let delete_state = Rc::clone(&state);
    tree.set_on_click(
        delete_button,
        Box::new(move |tree: &mut WidgetTree, target: WidgetId| {
            if target != delete_button || !tree.contains(delete_button) {
                return;
            }
            delete_selected(tree, &delete_state, view);
        }),
    );

    let undo_state = Rc::clone(&state);
    tree.set_on_click(
        undo_button,
        Box::new(move |tree: &mut WidgetTree, target: WidgetId| {
            if target != undo_button || !tree.contains(undo_button) {
                return;
            }
            undo(tree, &undo_state, view);
        }),
    );

    let redo_state = Rc::clone(&state);
    tree.set_on_click(
        redo_button,
        Box::new(move |tree: &mut WidgetTree, target: WidgetId| {
            if target != redo_button || !tree.contains(redo_button) {
                return;
            }
            redo(tree, &redo_state, view);
        }),
    );

    let canvas_state = Rc::clone(&state);
    tree.set_on_click(
        canvas,
        Box::new(move |tree: &mut WidgetTree, target: WidgetId| {
            if target != canvas || !tree.contains(canvas) {
                return;
            }
            clear_selection(tree, &canvas_state, view);
        }),
    );

    // El motor no tiene handler global: instalamos el MISMO handler de atajos
    // en cada blanco realmente enfocable.
    install_shortcut_handler(tree, &state, view, canvas);
    install_shortcut_handler(tree, &state, view, new_button);
    install_shortcut_handler(tree, &state, view, delete_button);
    install_shortcut_handler(tree, &state, view, undo_button);
    install_shortcut_handler(tree, &state, view, redo_button);

    Handles {
        root,
        canvas,
        new_button,
        undo_button,
        redo_button,
        delete_button,
        count_label,
        selection_label,
        state,
    }
}

fn create_element(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
) -> Element {
    // Crear durante un gesto cancela y revierte el drag ANTES de capturar el
    // snapshot: nunca se guarda una posición parcial como acción.
    cancel_active_drag(tree, editor);
    let before = {
        let state = editor.borrow();
        snapshot_document(&state)
    };
    let index = editor.borrow().elements.len();
    let key = {
        let mut state = editor.borrow_mut();
        let key = state.next_key;
        state.next_key = state.next_key.saturating_add(1);
        key
    };
    let pos = clamp_position(
        spawn_position(index),
        ELEMENT_SIZE,
        canvas_layout_size(tree, view.canvas),
    );
    let color = srgb_rgba_from_hex(ELEMENT_COLORS[index % ELEMENT_COLORS.len()], 1.0);
    let widget = tree.create_widget(
        Some(view.canvas),
        absolute_box(pos, ELEMENT_SIZE),
        element_paint(color, false),
    );
    tree.set_corner_radius(widget, ELEMENT_RADIUS);
    // Los elementos son enfocables: el click/atajo opera sobre el enfocado.
    tree.set_focusable(widget, true);
    let element = Element {
        key,
        widget,
        pos,
        size: ELEMENT_SIZE,
        color,
    };

    install_element_handlers(tree, editor, view, element);
    {
        let mut state = editor.borrow_mut();
        state.elements.push(element);
        state.selected = Some(key);
        state.drag = None;
        record_before(&mut state, before);
    }

    refresh_element_paints(tree, editor);
    tree.set_focus(Some(widget));
    update_status(tree, editor, view.status);
    element
}

fn install_element_handlers(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
    element: Element,
) {
    let widget = element.widget;
    let key = element.key;

    let click_state = Rc::clone(editor);
    tree.set_on_click(
        widget,
        Box::new(move |tree: &mut WidgetTree, target: WidgetId| {
            if target != widget
                || !tree.contains(widget)
                || !element_widget_is_current(&click_state, key, widget)
            {
                return;
            }
            select_element(tree, &click_state, view, key);
        }),
    );

    let drag_state = Rc::clone(editor);
    tree.set_on_drag(
        widget,
        Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
            if !tree.contains(widget) || !element_widget_is_current(&drag_state, key, widget) {
                return;
            }
            handle_drag(tree, &drag_state, view, key, info);
        }),
    );

    let key_state = Rc::clone(editor);
    tree.set_on_key(
        widget,
        Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| {
            if !tree.contains(widget) || !element_widget_is_current(&key_state, key, widget) {
                return false;
            }
            handle_shortcut_key(tree, &key_state, view, info)
        }),
    );
}

/// Identidad lógica de un callback de elemento: la key debe seguir mapeada al
/// MISMO `WidgetId` que capturó la closure. Un widget restaurado con la misma
/// key usa un id y callbacks nuevos, así que ninguna closure vieja lo toca.
fn element_widget_is_current(
    editor: &Rc<RefCell<EditorState>>,
    key: u64,
    widget: WidgetId,
) -> bool {
    editor
        .borrow()
        .elements
        .iter()
        .any(|element| element.key == key && element.widget == widget)
}

fn select_element(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
    key: u64,
) -> bool {
    // Un cambio de selección durante un gesto descarta el drag transitorio y
    // revierte la posición a la base (no es una acción de historial).
    if has_active_drag(editor) {
        cancel_active_drag(tree, editor);
    }
    let widget = {
        let mut state = editor.borrow_mut();
        let found = state
            .elements
            .iter()
            .find(|element| element.key == key)
            .map(|element| element.widget);
        let Some(widget) = found else {
            return false;
        };
        state.selected = Some(key);
        widget
    };

    refresh_element_paints(tree, editor);
    tree.set_focus(Some(widget));
    update_status(tree, editor, view.status);
    true
}

fn clear_selection(tree: &mut WidgetTree, editor: &Rc<RefCell<EditorState>>, view: ViewRefs) {
    cancel_active_drag(tree, editor);
    {
        let mut state = editor.borrow_mut();
        state.selected = None;
        state.drag = None;
    }
    refresh_element_paints(tree, editor);
    // El canvas es el blanco de teclado tras deseleccionar: Cmd/Ctrl+Z sigue
    // funcionando sin obligar a clickar un elemento.
    tree.set_focus(Some(view.canvas));
    update_status(tree, editor, view.status);
}

fn delete_selected(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
) -> bool {
    // Borrar durante un gesto también revierte el drag antes de operar.
    cancel_active_drag(tree, editor);
    let removed = {
        let mut state = editor.borrow_mut();
        let before = snapshot_document(&state);
        let Some(key) = state.selected else {
            return false;
        };
        let index = state.elements.iter().position(|element| element.key == key);
        let Some(index) = index else {
            state.selected = None;
            return false;
        };
        let element = state.elements.remove(index);
        state.selected = None;
        state.drag = None;
        record_before(&mut state, before);
        element
    };

    // El id pudo morir si otro callback borró antes: revalidar siempre.
    if tree.contains(removed.widget) {
        tree.remove(removed.widget);
    }
    refresh_element_paints(tree, editor);
    tree.set_focus(Some(view.canvas));
    update_status(tree, editor, view.status);
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shortcut {
    Undo,
    Redo,
}

/// Cmd/Ctrl+Z (undo) y Cmd/Ctrl+Shift+Z (redo). Alt queda FUERA: no se
/// consumen combinaciones que el handler no atiende. El char se compara sin
/// distinguir mayúsculas porque `EngineKey::Character` depende del `text` del
/// evento. `z` sin Cmd/Ctrl no es un atajo.
fn shortcut_from_key(info: &KeyInfo) -> Option<Shortcut> {
    if info.modifiers.alt {
        return None;
    }
    if !info.modifiers.cmd && !info.modifiers.ctrl {
        return None;
    }
    let EngineKey::Character(ch) = info.key else {
        return None;
    };
    if !ch.eq_ignore_ascii_case(&'z') {
        return None;
    }
    Some(if info.modifiers.shift {
        Shortcut::Redo
    } else {
        Shortcut::Undo
    })
}

fn install_shortcut_handler(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
    widget: WidgetId,
) {
    let state = Rc::clone(editor);
    tree.set_on_key(
        widget,
        Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| {
            if !tree.contains(widget) {
                return false;
            }
            handle_shortcut_key(tree, &state, view, info)
        }),
    );
}

fn handle_shortcut_key(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
    info: &KeyInfo,
) -> bool {
    if info.key == EngineKey::Delete {
        let has_selection = editor.borrow().selected.is_some();
        if !has_selection {
            return false;
        }
        return delete_selected(tree, editor, view);
    }
    match shortcut_from_key(info) {
        Some(Shortcut::Undo) => {
            undo(tree, editor, view);
            // Un undo reconocido se consume aunque el historial esté vacío:
            // es una acción atendida (no-op), no una tecla ignorada.
            true
        }
        Some(Shortcut::Redo) => {
            redo(tree, editor, view);
            true
        }
        None => false,
    }
}

fn snapshot_document(state: &EditorState) -> DocumentSnapshot {
    DocumentSnapshot {
        elements: state
            .elements
            .iter()
            .map(ElementSnapshot::from_element)
            .collect(),
        selected: state.selected,
    }
}

fn record_before(state: &mut EditorState, before: DocumentSnapshot) {
    state.history.undo.push(before);
    state.history.redo.clear();
}

fn undo(tree: &mut WidgetTree, editor: &Rc<RefCell<EditorState>>, view: ViewRefs) -> bool {
    cancel_active_drag(tree, editor);
    let target = {
        let mut state = editor.borrow_mut();
        let Some(target) = state.history.undo.pop() else {
            return false;
        };
        let current = snapshot_document(&state);
        state.history.redo.push(current);
        target
    };
    apply_document(tree, editor, view, &target);
    true
}

fn redo(tree: &mut WidgetTree, editor: &Rc<RefCell<EditorState>>, view: ViewRefs) -> bool {
    cancel_active_drag(tree, editor);
    let target = {
        let mut state = editor.borrow_mut();
        let Some(target) = state.history.redo.pop() else {
            return false;
        };
        let current = snapshot_document(&state);
        state.history.undo.push(current);
        target
    };
    apply_document(tree, editor, view, &target);
    true
}

/// Aplica un snapshot sin IDs: reutiliza el widget de cada key viva, recrea
/// con `WidgetId`/callbacks nuevos las keys que faltan, elimina las sobrantes
/// y restaura el orden exacto con `set_children`. `next_key` no se toca.
fn apply_document(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
    snapshot: &DocumentSnapshot,
) {
    let old_elements = {
        let mut state = editor.borrow_mut();
        std::mem::take(&mut state.elements)
    };
    let keep_keys = snapshot
        .elements
        .iter()
        .map(|element| element.key)
        .collect::<Vec<_>>();

    for old in &old_elements {
        if !keep_keys.contains(&old.key) && tree.contains(old.widget) {
            tree.remove(old.widget);
        }
    }

    let mut new_elements = Vec::with_capacity(snapshot.elements.len());
    for saved in &snapshot.elements {
        let reused = old_elements
            .iter()
            .find(|element| element.key == saved.key)
            .copied();
        let widget = match reused {
            Some(old) if tree.contains(old.widget) => {
                tree.set_style(old.widget, absolute_box(saved.pos, saved.size));
                old.widget
            }
            _ => {
                let widget = tree.create_widget(
                    Some(view.canvas),
                    absolute_box(saved.pos, saved.size),
                    element_paint(saved.color, false),
                );
                tree.set_corner_radius(widget, ELEMENT_RADIUS);
                // Widget restaurado: misma política enfocable que un alta normal.
                tree.set_focusable(widget, true);
                let element = Element {
                    key: saved.key,
                    widget,
                    pos: saved.pos,
                    size: saved.size,
                    color: saved.color,
                };
                install_element_handlers(tree, editor, view, element);
                widget
            }
        };
        new_elements.push(Element {
            key: saved.key,
            widget,
            pos: saved.pos,
            size: saved.size,
            color: saved.color,
        });
    }

    {
        let mut state = editor.borrow_mut();
        state.elements = new_elements;
        state.drag = None;
        let selected = snapshot
            .selected
            .filter(|key| state.elements.iter().any(|element| element.key == *key));
        state.selected = selected;
    }

    let ids = {
        let state = editor.borrow();
        state
            .elements
            .iter()
            .map(|element| element.widget)
            .collect::<Vec<_>>()
    };
    tree.set_children(view.canvas, &ids);

    let focus = {
        let state = editor.borrow();
        state
            .selected
            .and_then(|key| state.elements.iter().find(|element| element.key == key))
            .map(|element| element.widget)
    };
    tree.set_focus(focus.or(Some(view.canvas)));
    refresh_element_paints(tree, editor);
    update_status(tree, editor, view.status);
}

fn has_active_drag(editor: &Rc<RefCell<EditorState>>) -> bool {
    editor.borrow().drag.is_some()
}

/// Cancela el drag activo revirtiendo la posición a la base capturada en
/// `Started`. Descarta el snapshot transitorio sin tocar las pilas de
/// historial: un `Moved`/`Ended` tardío encuentra `drag = None` y no escribe.
fn cancel_active_drag(tree: &mut WidgetTree, editor: &Rc<RefCell<EditorState>>) {
    let session = {
        let mut state = editor.borrow_mut();
        state.drag.take()
    };
    let Some(session) = session else {
        return;
    };
    let target = {
        let mut state = editor.borrow_mut();
        state
            .elements
            .iter_mut()
            .find(|element| element.key == session.key)
            .map(|element| {
                element.pos = session.base;
                (element.widget, element.size)
            })
    };
    if let Some((widget, size)) = target
        && tree.contains(widget)
    {
        tree.set_style(widget, absolute_box(session.base, size));
    }
}

fn handle_drag(
    tree: &mut WidgetTree,
    editor: &Rc<RefCell<EditorState>>,
    view: ViewRefs,
    key: u64,
    info: &DragInfo,
) {
    match info.phase {
        DragPhase::Started => {
            // Un nuevo Started descarta cualquier gesto anterior sin commit.
            cancel_active_drag(tree, editor);
            let base = {
                let state = editor.borrow();
                state
                    .elements
                    .iter()
                    .find(|element| element.key == key)
                    .map(|element| element.pos)
            };
            let Some(base) = base else {
                return;
            };
            if !select_element(tree, editor, view, key) {
                return;
            }
            // Snapshot PRE movimiento, ya con la selección del gesto.
            let before = {
                let state = editor.borrow();
                snapshot_document(&state)
            };
            let mut state = editor.borrow_mut();
            state.drag = Some(DragSession { key, base, before });
        }
        DragPhase::Moved => {
            let Some((base, size, widget)) = drag_target(editor, key) else {
                return;
            };
            let next = clamp_position(
                [base[0] + info.total[0], base[1] + info.total[1]],
                size,
                canvas_layout_size(tree, view.canvas),
            );
            {
                let mut state = editor.borrow_mut();
                let Some(element) = state.elements.iter_mut().find(|element| element.key == key)
                else {
                    return;
                };
                element.pos = next;
            }
            tree.set_style(widget, absolute_box(next, size));
        }
        DragPhase::Ended => {
            let Some(session) = take_drag(editor, key) else {
                return;
            };
            let Some((size, widget)) = element_size_widget(editor, key) else {
                return;
            };
            let next = clamp_position(
                [
                    session.base[0] + info.total[0],
                    session.base[1] + info.total[1],
                ],
                size,
                canvas_layout_size(tree, view.canvas),
            );
            {
                let mut state = editor.borrow_mut();
                let Some(element) = state.elements.iter_mut().find(|element| element.key == key)
                else {
                    return;
                };
                element.pos = next;
                // Una ÚNICA entrada por gesto, y solo si la posición final
                // difiere de la base. Volver a la base es un no-op de
                // historial y conserva el redo.
                if next != session.base {
                    record_before(&mut state, session.before);
                }
            }
            tree.set_style(widget, absolute_box(next, size));
        }
        DragPhase::Cancelled => {
            let Some(session) = take_drag(editor, key) else {
                return;
            };
            let Some((size, widget)) = element_size_widget(editor, key) else {
                return;
            };
            {
                let mut state = editor.borrow_mut();
                let Some(element) = state.elements.iter_mut().find(|element| element.key == key)
                else {
                    return;
                };
                element.pos = session.base;
            }
            if tree.contains(widget) {
                tree.set_style(widget, absolute_box(session.base, size));
            }
        }
    }
}

fn drag_target(
    editor: &Rc<RefCell<EditorState>>,
    key: u64,
) -> Option<([f32; 2], [f32; 2], WidgetId)> {
    let state = editor.borrow();
    let drag = state.drag.as_ref()?;
    if drag.key != key {
        return None;
    }
    let element = state.elements.iter().find(|element| element.key == key)?;
    Some((drag.base, element.size, element.widget))
}

fn take_drag(editor: &Rc<RefCell<EditorState>>, key: u64) -> Option<DragSession> {
    let mut state = editor.borrow_mut();
    if state.drag.as_ref().is_some_and(|drag| drag.key == key) {
        state.drag.take()
    } else {
        None
    }
}

fn element_size_widget(
    editor: &Rc<RefCell<EditorState>>,
    key: u64,
) -> Option<([f32; 2], WidgetId)> {
    let state = editor.borrow();
    state
        .elements
        .iter()
        .find(|element| element.key == key)
        .map(|element| (element.size, element.widget))
}

fn refresh_element_paints(tree: &mut WidgetTree, editor: &Rc<RefCell<EditorState>>) {
    let paints = {
        let state = editor.borrow();
        state
            .elements
            .iter()
            .map(|element| {
                let selected = state.selected == Some(element.key);
                (
                    element.widget,
                    element_paint(element.color, selected),
                    element_radius(selected),
                )
            })
            .collect::<Vec<_>>()
    };
    for (widget, paint, radius) in paints {
        if tree.contains(widget) {
            tree.set_paint(widget, paint);
            tree.set_corner_radius(widget, radius);
        }
    }
}

fn update_status(tree: &mut WidgetTree, editor: &Rc<RefCell<EditorState>>, labels: StatusLabels) {
    let (count, selection) = {
        let state = editor.borrow();
        (state.elements.len(), state.selected)
    };
    set_label(tree, labels.count, format!("Elementos: {count}"));
    let selection_text = match selection {
        Some(key) => format!("Selección: #{key}"),
        None => String::from("Selección: —"),
    };
    set_label(tree, labels.selection, selection_text);
}

fn set_label(tree: &mut WidgetTree, id: WidgetId, content: String) {
    tree.set_paint(
        id,
        text_paint(&content, STATUS_FONT_SIZE, TEXT_RGB, Some(600.0)),
    );
}

fn canvas_layout_size(tree: &WidgetTree, canvas: WidgetId) -> Option<[f32; 2]> {
    tree.layout(canvas)
        .map(|layout| [layout.size.width, layout.size.height])
}

fn clamp_position(pos: [f32; 2], size: [f32; 2], canvas: Option<[f32; 2]>) -> [f32; 2] {
    match canvas {
        Some(canvas) => [
            clamp_axis(pos[0], (canvas[0] - size[0]).max(0.0)),
            clamp_axis(pos[1], (canvas[1] - size[1]).max(0.0)),
        ],
        // Sin layout todavía no hay cota superior conocida; el suelo sigue
        // siendo 0 para no generar offsets negativos.
        None => [
            clamp_axis(pos[0], f32::INFINITY),
            clamp_axis(pos[1], f32::INFINITY),
        ],
    }
}

fn clamp_axis(value: f32, max: f32) -> f32 {
    let value = if value.is_nan() { 0.0 } else { value };
    value.clamp(0.0, max.max(0.0))
}

fn spawn_position(index: usize) -> [f32; 2] {
    let column = index % SPAWN_COLUMNS;
    let row = (index / SPAWN_COLUMNS) % SPAWN_ROWS;
    [
        SPAWN_ORIGIN[0] + column as f32 * SPAWN_STEP[0],
        SPAWN_ORIGIN[1] + row as f32 * SPAWN_STEP[1],
    ]
}

fn element_paint(color: [f32; 4], selected: bool) -> Paint {
    Paint::Solid {
        color: if selected {
            selected_color(color)
        } else {
            color
        },
    }
}

fn element_radius(selected: bool) -> f32 {
    if selected {
        SELECTED_RADIUS
    } else {
        ELEMENT_RADIUS
    }
}

fn selected_color(color: [f32; 4]) -> [f32; 4] {
    let mix = SELECTION_MIX;
    [
        color[0] + (1.0 - color[0]) * mix,
        color[1] + (1.0 - color[1]) * mix,
        color[2] + (1.0 - color[2]) * mix,
        color[3],
    ]
}

fn solid(rgb: u32) -> Paint {
    Paint::Solid {
        color: srgb_rgba_from_hex(rgb, 1.0),
    }
}

fn text_paint(content: &str, font_size: f32, rgb: u32, weight: Option<f32>) -> Paint {
    Paint::Text {
        content: content.to_string(),
        font_size,
        color: srgb_rgba_from_hex(rgb, 1.0),
        family: None,
        weight,
    }
}

fn flex_fill() -> Style {
    Style {
        flex_grow: 1.0,
        flex_basis: length(0.0),
        min_size: Size {
            width: zero(),
            height: zero(),
        },
        ..Style::default()
    }
}

fn absolute_box(pos: [f32; 2], size: [f32; 2]) -> Style {
    Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(pos[0]),
            top: length(pos[1]),
            right: auto(),
            bottom: auto(),
        },
        size: Size {
            width: length(size[0]),
            height: length(size[1]),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

fn button(tree: &mut WidgetTree, parent: WidgetId, content: &str, rgb: u32) -> WidgetId {
    let id = tree.create_widget(
        Some(parent),
        Style {
            size: Size {
                width: length(BUTTON_WIDTH),
                height: length(BUTTON_HEIGHT),
            },
            flex_shrink: 0.0,
            align_items: AlignItems::CENTER,
            justify_content: JustifyContent::CENTER,
            ..Style::default()
        },
        solid(rgb),
    );
    tree.set_corner_radius(id, BUTTON_RADIUS);
    // El botón (no su etiqueta) es el blanco de foco/click.
    tree.set_focusable(id, true);
    let label = tree.create_widget(
        Some(id),
        Style {
            flex_shrink: 0.0,
            ..Style::default()
        },
        text_paint(content, STATUS_FONT_SIZE, ON_ACCENT_RGB, Some(600.0)),
    );
    // El texto del botón es decorativo: el blanco de foco es el botón.
    tree.set_focusable(label, false);
    id
}

fn toolbar_label(
    tree: &mut WidgetTree,
    parent: WidgetId,
    content: &str,
    rgb: u32,
    font_size: f32,
) -> WidgetId {
    tree.create_widget(
        Some(parent),
        Style {
            flex_shrink: 0.0,
            ..Style::default()
        },
        text_paint(content, font_size, rgb, Some(600.0)),
    )
}
