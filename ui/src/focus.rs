//! Referencias declarativas a editores y solicitudes de foco diferidas.
//!
//! `EditorRef` permite que el modelo actúe sobre un `TextField` o `TextArea`
//! de `view!` sin conservar un `WidgetId` ni recibir el `WidgetTree`. Las
//! solicitudes se aplican en el siguiente frame en que el editor esté montado;
//! por eso también sirven para enfocar una fila que acaba de agregarse a un
//! `for`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine::tree::{TreeId, WidgetId, WidgetTree};

use crate::hot::EditorHandle;
use crate::scope::Scope;

static NEXT_EDITOR_REF_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_ATTACHMENT_ID: AtomicU64 = AtomicU64::new(1);
/// Orden de los comandos de TODAS las referencias: dos editores se piden desde
/// colas distintas y gana el último pedido.
static NEXT_COMMAND: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static ATTACHED_EDITORS: std::cell::RefCell<
        std::collections::HashMap<(TreeId, u64), AttachedEditor>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    /// Orden del último foco aplicado en cada árbol.
    static LAST_FOCUS: std::cell::RefCell<std::collections::HashMap<TreeId, u64>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Referencia clonable a un editor declarado con `editor_ref: ref(...)`.
///
/// Cada referencia debe estar asociada a un único editor montado a la vez.
/// Los comandos se encolan, así que se pueden pedir antes de que una fila
/// dinámica exista o desde un callback de `view!`.
#[derive(Clone)]
pub struct EditorRef {
    inner: Arc<EditorRefInner>,
}

struct EditorRefInner {
    id: u64,
    pending: Mutex<VecDeque<(u64, EditorCommand)>>,
    focused: AtomicBool,
}

#[derive(Debug)]
enum EditorCommand {
    Focus,
    SetTextAndCaret { text: String, caret: usize },
}

#[derive(Clone)]
struct AttachedEditor {
    attachment_id: u64,
    widget: WidgetId,
    handle: EditorHandle,
    inner: Arc<EditorRefInner>,
}

impl EditorRef {
    /// Crea una referencia que puede enlazarse después desde `view!`.
    #[must_use]
    pub fn new() -> Self {
        let id = NEXT_EDITOR_REF_ID.fetch_add(1, Ordering::Relaxed);
        assert_ne!(id, 0, "se agotaron las identidades de EditorRef");
        Self {
            inner: Arc::new(EditorRefInner {
                id,
                pending: Mutex::new(VecDeque::new()),
                focused: AtomicBool::new(false),
            }),
        }
    }

    /// Encola una petición para enfocar el editor en el siguiente frame.
    ///
    /// El editor queda a la vista: los scrolls que lo contienen se desplazan lo
    /// necesario, también si en el mismo cambio se inserta un mensaje de error o
    /// se despliega su sección. Si se piden varios editores antes del frame, el
    /// foco es del último que pueda recibirlo; los anteriores no reciben foco ni
    /// mueven la página.
    pub fn focus(&self) {
        self.enqueue(EditorCommand::Focus);
    }

    /// Reemplaza el texto y deja el caret en `caret` (índice de caracteres).
    ///
    /// El texto se actualiza por la misma ruta del control que la edición del
    /// usuario, por lo que notifica `on_change` si realmente cambió.
    pub fn set_text_and_caret(&self, text: impl Into<String>, caret: usize) {
        self.enqueue(EditorCommand::SetTextAndCaret {
            text: text.into(),
            caret,
        });
    }

    /// Informa si el editor referenciado tiene foco en el árbol vigente.
    #[must_use]
    pub fn is_focused(&self) -> bool {
        self.inner.focused.load(Ordering::Acquire)
    }

    /// Alias de [`Self::is_focused`].
    #[must_use]
    pub fn has_focus(&self) -> bool {
        self.is_focused()
    }

    fn enqueue(&self, command: EditorCommand) {
        let mut pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let order = NEXT_COMMAND.fetch_add(1, Ordering::Relaxed);
        pending.push_back((order, command));
    }
}

impl Default for EditorRef {
    fn default() -> Self {
        Self::new()
    }
}

/// Asocia una referencia de modelo al handle recién montado por `view!`.
///
/// Esta función es infraestructura de expansión de macro, no hace falta
/// llamarla desde una app.
#[doc(hidden)]
pub fn register_editor_ref(
    tree: &mut WidgetTree,
    scope: &Scope,
    reference: EditorRef,
    handle: EditorHandle,
) {
    let widget = editor_widget(&handle);
    let tree_id = tree.id();
    let reference_id = reference.inner.id;
    let attachment_id = NEXT_ATTACHMENT_ID.fetch_add(1, Ordering::Relaxed);
    assert_ne!(
        attachment_id, 0,
        "se agotaron las asociaciones de EditorRef"
    );

    ATTACHED_EDITORS.with(|attached| {
        attached.borrow_mut().insert(
            (tree_id, reference_id),
            AttachedEditor {
                attachment_id,
                widget,
                handle,
                inner: Arc::clone(&reference.inner),
            },
        );
    });

    reference
        .inner
        .focused
        .store(tree.focused() == Some(widget), Ordering::Release);

    let focus_inner = Arc::clone(&reference.inner);
    let focus_listener = tree.add_focus_listener(
        widget,
        Box::new(move |_, _| {
            update_focus_if_current(tree_id, reference_id, attachment_id, &focus_inner, true);
        }),
    );
    let _ = scope.own_listener(focus_listener);

    let blur_inner = Arc::clone(&reference.inner);
    let blur_listener = tree.add_blur_listener(
        widget,
        Box::new(move |_, _| {
            update_focus_if_current(tree_id, reference_id, attachment_id, &blur_inner, false);
        }),
    );
    let _ = scope.own_listener(blur_listener);

    scope.on_release(move || {
        let removed = ATTACHED_EDITORS.with(|attached| {
            let mut attached = attached.borrow_mut();
            if attached
                .get(&(tree_id, reference_id))
                .is_some_and(|current| current.attachment_id == attachment_id)
            {
                attached.remove(&(tree_id, reference_id));
                if !attached.keys().any(|(tree, _)| *tree == tree_id) {
                    LAST_FOCUS.with(|last| last.borrow_mut().remove(&tree_id));
                }
                true
            } else {
                false
            }
        });
        if removed {
            reference.inner.focused.store(false, Ordering::Release);
        }
    });

    apply(tree, tree_id, &[reference_id]);
}

/// Aplica solicitudes pendientes al inicio del frame, después del drenaje
/// reactivo y de la reconciliación de ramas/listas.
#[doc(hidden)]
pub fn apply_pending(tree: &mut WidgetTree) {
    let tree_id = tree.id();
    let refs = ATTACHED_EDITORS.with(|attached| {
        attached
            .borrow()
            .iter()
            .filter(|((registered_tree, _), _)| *registered_tree == tree_id)
            .map(|((_, reference_id), _)| *reference_id)
            .collect::<Vec<_>>()
    });
    apply(tree, tree_id, &refs);
}

/// Aplica, en el orden en que se pidieron, los comandos de `references`.
fn apply(tree: &mut WidgetTree, tree_id: TreeId, references: &[u64]) {
    let mut batch = Vec::new();
    for &reference_id in references {
        let Some(attached) = attached(tree_id, reference_id) else {
            continue;
        };
        if !tree.contains(attached.widget) {
            continue;
        }
        let mut pending = attached
            .inner
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        batch.extend(
            pending
                .drain(..)
                .map(|(order, command)| (order, reference_id, command)),
        );
    }
    batch.sort_unstable_by_key(|(order, ..)| *order);
    for index in 0..batch.len() {
        let (order, reference_id, command) = &batch[index];
        // Un callback del comando anterior pudo desmontar o cambiar el editor.
        let Some(attached) = attached(tree_id, *reference_id) else {
            continue;
        };
        if !tree.contains(attached.widget) {
            continue;
        }
        match command {
            EditorCommand::Focus => {
                let newer = LAST_FOCUS.with(|last| last.borrow().get(&tree_id) > Some(order));
                let replaced = newer
                    || batch[index + 1..].iter().any(|(_, later, command)| {
                        matches!(command, EditorCommand::Focus) && can_focus(tree, tree_id, *later)
                    });
                if replaced {
                    continue;
                }
                match &attached.handle {
                    EditorHandle::TextField(handle) => handle.borrow_mut().focus(tree),
                    EditorHandle::TextArea(handle) => handle.borrow().focus(tree),
                }
                if tree.focused() == Some(attached.widget) {
                    LAST_FOCUS.with(|last| last.borrow_mut().insert(tree_id, *order));
                }
            }
            EditorCommand::SetTextAndCaret { text, caret } => match &attached.handle {
                EditorHandle::TextField(handle) => {
                    handle.borrow_mut().set_text_and_caret(tree, text, *caret);
                }
                EditorHandle::TextArea(handle) => {
                    handle.borrow().set_text_and_caret(tree, text, *caret);
                }
            },
        }
    }
    for &reference_id in references {
        if let Some(attached) = attached(tree_id, reference_id)
            && tree.contains(attached.widget)
        {
            attached
                .inner
                .focused
                .store(tree.focused() == Some(attached.widget), Ordering::Release);
        }
    }
}

fn attached(tree_id: TreeId, reference_id: u64) -> Option<AttachedEditor> {
    ATTACHED_EDITORS.with(|editors| editors.borrow().get(&(tree_id, reference_id)).cloned())
}

fn can_focus(tree: &WidgetTree, tree_id: TreeId, reference_id: u64) -> bool {
    attached(tree_id, reference_id)
        .is_some_and(|editor| tree.contains(editor.widget) && tree.can_focus(editor.widget))
}

fn update_focus_if_current(
    tree_id: TreeId,
    reference_id: u64,
    attachment_id: u64,
    inner: &EditorRefInner,
    focused: bool,
) {
    let is_current = ATTACHED_EDITORS.with(|attached| {
        attached
            .borrow()
            .get(&(tree_id, reference_id))
            .is_some_and(|current| current.attachment_id == attachment_id)
    });
    if is_current {
        inner.focused.store(focused, Ordering::Release);
    }
}

fn editor_widget(handle: &EditorHandle) -> WidgetId {
    match handle {
        EditorHandle::TextField(handle) => handle.borrow().id(),
        EditorHandle::TextArea(handle) => handle.borrow().id(),
    }
}
