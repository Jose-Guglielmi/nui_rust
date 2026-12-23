//! Flujos de edición por bloques montados íntegramente con `view!`.
#![cfg(debug_assertions)]

use std::sync::{Arc, Mutex, Weak};

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::text_edit::TextEditSnapshot;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{ContextStore, EditorRef, Scope, UiContext};

static SIGNAL_TEST_LOCK: Mutex<()> = Mutex::new(());

struct Bloque {
    id: u32,
    titulo: Signal<bool>,
    texto: Signal<String>,
    editor: EditorRef,
    modelo: Weak<Modelo>,
}

impl PartialEq for Bloque {
    fn eq(&self, otro: &Self) -> bool {
        self.id == otro.id
    }
}

impl Bloque {
    fn enter(&self, id: u32, evento: &TextEditSnapshot) -> bool {
        if let Some(modelo) = self.modelo.upgrade() {
            modelo.separar(id, evento);
        }
        true
    }

    fn backspace(&self, id: u32, evento: &TextEditSnapshot) {
        if let Some(modelo) = self.modelo.upgrade() {
            modelo.unir_o_borrar(id, evento);
        }
    }

    fn change(&self) {
        if !self.titulo.get()
            && let Some(resto) = self.texto.get().strip_prefix("## ")
        {
            self.texto.set(resto.to_owned());
            self.titulo.set(true);
            self.editor.focus();
        }
    }
}

struct Modelo {
    titulo: Signal<String>,
    descripcion: Signal<String>,
    bloques: Signal<Vec<Arc<Bloque>>>,
    editando: Signal<bool>,
    titulo_editor: EditorRef,
    descripcion_editor: EditorRef,
    siguiente_id: std::sync::atomic::AtomicU32,
}

impl Modelo {
    fn nuevo() -> Arc<Self> {
        let modelo = Arc::new(Self {
            titulo: Signal::new("Documento".to_owned()),
            descripcion: Signal::new("Descripción inicial".to_owned()),
            bloques: Signal::new(Vec::new()),
            editando: Signal::new(false),
            titulo_editor: EditorRef::new(),
            descripcion_editor: EditorRef::new(),
            siguiente_id: std::sync::atomic::AtomicU32::new(2),
        });
        modelo
            .bloques
            .set(vec![modelo.crear_bloque(1, false, "inicio")]);
        modelo
    }

    fn crear_bloque(self: &Arc<Self>, id: u32, titulo: bool, texto: &str) -> Arc<Bloque> {
        Arc::new(Bloque {
            id,
            titulo: Signal::new(titulo),
            texto: Signal::new(texto.to_owned()),
            editor: EditorRef::new(),
            modelo: Arc::downgrade(self),
        })
    }

    fn alternar(&self) {
        self.editando.set(!self.editando.get());
    }

    fn enter_titulo(&self, _evento: &TextEditSnapshot) -> bool {
        self.descripcion_editor.focus();
        true
    }

    fn enter_descripcion(&self, _evento: &TextEditSnapshot) -> bool {
        if let Some(bloque) = self.bloques.get().first() {
            bloque.editor.focus();
        }
        true
    }

    fn separar(self: &Arc<Self>, id: u32, evento: &TextEditSnapshot) {
        let mut bloques = self.bloques.get();
        let Some(indice) = bloques.iter().position(|bloque| bloque.id == id) else {
            return;
        };
        let caret = evento.caret.min(evento.text.chars().count());
        let byte = evento
            .text
            .char_indices()
            .nth(caret)
            .map_or(evento.text.len(), |(byte, _)| byte);
        let anterior = evento.text[..byte].to_owned();
        let siguiente = evento.text[byte..].to_owned();
        let nuevo_id = self
            .siguiente_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nuevo = self.crear_bloque(nuevo_id, false, &siguiente);

        bloques[indice].texto.set(anterior);
        bloques.insert(indice + 1, Arc::clone(&nuevo));
        self.bloques.set(bloques);
        nuevo.editor.set_text_and_caret(siguiente, 0);
        nuevo.editor.focus();
    }

    fn unir_o_borrar(self: &Arc<Self>, id: u32, evento: &TextEditSnapshot) {
        let mut bloques = self.bloques.get();
        let Some(indice) = bloques.iter().position(|bloque| bloque.id == id) else {
            return;
        };
        if indice == 0 {
            return;
        }

        let anterior = Arc::clone(&bloques[indice - 1]);
        let texto_anterior = anterior.texto.get();
        let caret = texto_anterior.chars().count();
        let texto_unido = if evento.text.is_empty() {
            texto_anterior
        } else {
            format!("{texto_anterior}{}", evento.text)
        };
        if !evento.text.is_empty() {
            anterior.texto.set(texto_unido.clone());
        }
        bloques.remove(indice);
        self.bloques.set(bloques);
        anterior.editor.set_text_and_caret(texto_unido, caret);
        anterior.editor.focus();
    }
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn mount(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, model: Arc<Modelo>) {
    let context = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, root).unwrap();
    ui.set_context_store(&context);
    let _ = ui::view!(ui => Column {
        key: "bloques-root",
        Button {
            key: "alternar",
            text: "Leer/Editar",
            on_click: action(model.alternar)
        }
        if model.editando {
            Column { key: "edicion",
                TextField {
                    key: "titulo-editor",
                    text: bind(model.titulo),
                    a11y_label: "Título",
                    editor_ref: ref(model.titulo_editor),
                    on_enter: action(model.enter_titulo)
                }
                TextArea {
                    key: "descripcion-editor",
                    text: bind(model.descripcion),
                    a11y_label: "Descripción",
                    editor_ref: ref(model.descripcion_editor),
                    on_enter: action(model.enter_descripcion)
                }
                for bloque in model.bloques, key = bloque.id {
                    Column { key: "fila-bloque",
                        if bloque.titulo {
                            TextField {
                                key: "titulo-bloque",
                                text: bind(bloque.texto),
                                editor_ref: ref(bloque.editor),
                                on_enter: action(bloque.enter(bloque.id)),
                                on_backspace_at_start: action(bloque.backspace(bloque.id)),
                                on_change: action(bloque.change)
                            }
                        } else {
                            TextArea {
                                key: "parrafo-bloque",
                                text: bind(bloque.texto),
                                editor_ref: ref(bloque.editor),
                                on_enter: action(bloque.enter(bloque.id)),
                                on_backspace_at_start: action(bloque.backspace(bloque.id)),
                                on_change: action(bloque.change)
                            }
                        }
                    }
                }
            }
        } else {
            Column { key: "lectura",
                Text { key: "titulo-lectura", text: bind(model.titulo) }
                Text { key: "descripcion-lectura", text: bind(model.descripcion) }
            }
        }
    });
}

fn flush(tree: &mut WidgetTree) {
    let runtime = StateRuntime::new();
    for _ in 0..8 {
        if !drain_ui(&runtime, tree) {
            break;
        }
    }
    ui::focus::apply_pending(tree);
}

fn key(key: EngineKey) -> KeyInfo {
    let text = match key {
        EngineKey::Character(ch) => Some(ch),
        _ => None,
    };
    KeyInfo {
        key,
        text,
        modifiers: KeyModifiers::default(),
    }
}

fn handle_value(tree: &WidgetTree, handle: &ui::hot::EditorHandle) -> String {
    match handle {
        ui::hot::EditorHandle::TextField(handle) => handle.borrow().value(tree),
        ui::hot::EditorHandle::TextArea(handle) => handle.borrow().value(tree),
    }
}

fn handle_id(handle: &ui::hot::EditorHandle) -> WidgetId {
    match handle {
        ui::hot::EditorHandle::TextField(handle) => handle.borrow().id(),
        ui::hot::EditorHandle::TextArea(handle) => handle.borrow().id(),
    }
}

fn handle_caret(handle: &ui::hot::EditorHandle) -> usize {
    match handle {
        ui::hot::EditorHandle::TextField(handle) => handle.borrow().caret(),
        ui::hot::EditorHandle::TextArea(handle) => handle.borrow().caret(),
    }
}

fn editor_by_value(
    view_id: &str,
    key: &str,
    tree: &WidgetTree,
    value: &str,
) -> ui::hot::EditorHandle {
    ui::hot::editor_handles_for_test(view_id, key)
        .into_iter()
        .find(|handle| handle_value(tree, handle) == value)
        .unwrap_or_else(|| panic!("no hay editor {key:?} con valor {value:?}"))
}

fn type_text(tree: &mut WidgetTree, editor: &EditorRef, text: &str) {
    editor.focus();
    ui::focus::apply_pending(tree);
    for ch in text.chars() {
        let handle = ui::hot::editor_handles_for_test(
            &ui::hot::last_registered_view_id().expect("vista registrada"),
            "parrafo-bloque",
        )
        .into_iter()
        .find(|handle| {
            matches!(
                handle,
                ui::hot::EditorHandle::TextArea(_)
                    if handle_id(handle) == tree.focused().unwrap_or(WidgetId::dangling())
            )
        })
        .expect("TextArea enfocado");
        assert!(tree.invoke_on_key(handle_id(&handle), &key(EngineKey::Character(ch))));
        flush(tree);
    }
}

#[test]
fn view_editor_ref_supports_block_split_merge_heading_and_reactive_toggle() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ui::hot::reset_kept_state_for_test();

    let model = Modelo::nuevo();
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, root, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().expect("vista registrada");

    assert!(ui::hot::editor_handles_for_test(&view_id, "titulo-editor").is_empty());
    let toggle = ui::hot::button_handle_for_test(&view_id, "alternar").unwrap();
    assert!(tree.try_invoke_on_click(toggle.borrow().id()));
    flush(&mut tree);
    assert!(model.editando.get());
    assert_eq!(
        ui::hot::editor_handles_for_test(&view_id, "titulo-editor").len(),
        1
    );

    // Enter en el título debe enfocar la descripción; Enter en descripción,
    // el primer bloque dinámico.
    model.titulo_editor.focus();
    ui::focus::apply_pending(&mut tree);
    let title = ui::hot::editor_handle_for_test(&view_id, "titulo-editor").unwrap();
    assert!(tree.invoke_on_key(handle_id(&title), &key(EngineKey::Enter)));
    flush(&mut tree);
    assert!(model.descripcion_editor.is_focused());
    let description = ui::hot::editor_handle_for_test(&view_id, "descripcion-editor").unwrap();
    assert!(tree.invoke_on_key(handle_id(&description), &key(EngineKey::Enter)));
    flush(&mut tree);
    let first = Arc::clone(&model.bloques.get()[0]);
    assert!(first.editor.is_focused());

    // Enter en el medio divide por índice de char, no por bytes UTF-8.
    first.editor.set_text_and_caret("abç🙂", 2);
    first.editor.focus();
    ui::focus::apply_pending(&mut tree);
    let first_editor = editor_by_value(&view_id, "parrafo-bloque", &tree, "abç🙂");
    assert!(tree.invoke_on_key(handle_id(&first_editor), &key(EngineKey::Enter)));
    flush(&mut tree);
    let blocks = model.bloques.get();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].texto.get(), "ab");
    assert_eq!(blocks[1].texto.get(), "ç🙂");
    assert!(blocks[1].editor.is_focused());
    let second_editor = editor_by_value(&view_id, "parrafo-bloque", &tree, "ç🙂");
    assert_eq!(handle_caret(&second_editor), 0);

    // Enter al final crea una fila nueva y la enfoca cuando ya está montada.
    blocks[1].editor.set_text_and_caret("ç🙂", 2);
    blocks[1].editor.focus();
    ui::focus::apply_pending(&mut tree);
    let second_editor = editor_by_value(&view_id, "parrafo-bloque", &tree, "ç🙂");
    assert!(tree.invoke_on_key(handle_id(&second_editor), &key(EngineKey::Enter)));
    flush(&mut tree);
    let blocks = model.bloques.get();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[2].texto.get(), "");
    assert!(blocks[2].editor.is_focused());

    // Backspace al inicio de uno no vacío une con el anterior y restaura
    // caret/foco sobre el bloque retenido.
    blocks[2].editor.set_text_and_caret("fin", 0);
    blocks[2].editor.focus();
    ui::focus::apply_pending(&mut tree);
    let third_editor = editor_by_value(&view_id, "parrafo-bloque", &tree, "fin");
    assert!(tree.invoke_on_key(handle_id(&third_editor), &key(EngineKey::Backspace)));
    flush(&mut tree);
    let blocks = model.bloques.get();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1].texto.get(), "ç🙂fin");
    assert!(blocks[1].editor.is_focused());
    assert_eq!(
        handle_caret(&editor_by_value(
            &view_id,
            "parrafo-bloque",
            &tree,
            "ç🙂fin"
        )),
        2
    );

    // Backspace al inicio de un bloque vacío lo elimina y enfoca el anterior
    // con el caret en su final.
    blocks[1].editor.set_text_and_caret("ç🙂fin", 5);
    blocks[1].editor.focus();
    ui::focus::apply_pending(&mut tree);
    let second_editor = editor_by_value(&view_id, "parrafo-bloque", &tree, "ç🙂fin");
    assert!(tree.invoke_on_key(handle_id(&second_editor), &key(EngineKey::Enter)));
    flush(&mut tree);
    let blocks = model.bloques.get();
    let previous_id = blocks[1].id;
    let empty = Arc::clone(&blocks[2]);
    let empty_editor = editor_by_value(&view_id, "parrafo-bloque", &tree, "");
    assert!(tree.invoke_on_key(handle_id(&empty_editor), &key(EngineKey::Backspace)));
    flush(&mut tree);
    let blocks = model.bloques.get();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1].id, previous_id);
    assert_ne!(blocks[1].id, empty.id);
    assert!(blocks[1].editor.is_focused());
    assert_eq!(
        handle_caret(&editor_by_value(
            &view_id,
            "parrafo-bloque",
            &tree,
            "ç🙂fin"
        )),
        5
    );

    // El on_change del TextArea transforma el prefijo y el if reactivo
    // reemplaza el control por un TextField conservando la EditorRef.
    blocks[1].editor.set_text_and_caret("ç🙂fin", 5);
    blocks[1].editor.focus();
    ui::focus::apply_pending(&mut tree);
    let last = Arc::clone(&blocks[1]);
    let current = editor_by_value(&view_id, "parrafo-bloque", &tree, "ç🙂fin");
    assert!(tree.invoke_on_key(handle_id(&current), &key(EngineKey::Enter)));
    flush(&mut tree);
    let heading = Arc::clone(&model.bloques.get()[2]);
    assert!(heading.texto.get().is_empty());
    type_text(&mut tree, &heading.editor, "## ");
    assert!(heading.titulo.get());
    assert_eq!(heading.texto.get(), "");
    let heading_editor = ui::hot::editor_handles_for_test(&view_id, "titulo-bloque")
        .into_iter()
        .find(|handle| handle_id(handle) == tree.focused().unwrap())
        .expect("la EditorRef reenlaza el TextField recién montado");
    assert!(matches!(
        heading_editor,
        ui::hot::EditorHandle::TextField(_)
    ));
    assert!(heading.editor.is_focused());
    assert_eq!(last.texto.get(), "ç🙂fin");

    // La rama de lectura también reacciona a la misma Signal<bool>.
    assert!(tree.try_invoke_on_click(toggle.borrow().id()));
    flush(&mut tree);
    assert!(!model.editando.get());
    assert!(ui::hot::editor_handles_for_test(&view_id, "titulo-editor").is_empty());
    scope.dismount(&mut tree);
    ui::hot::reset_kept_state_for_test();
}
