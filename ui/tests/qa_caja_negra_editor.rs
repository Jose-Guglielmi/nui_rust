//! QA de caja negra del editor por bloques (etapa 1 + superficie `view!`).
//!
//! Escritos solo a partir de la documentación pública (`docs/guia-apps`,
//! `ui-macros/README.md`) y de las firmas exportadas; no dependen de detalles
//! internos. El modelo de bloques vive en el test, como lo haría una app.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use engine::config::ImeEvent;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::controls::text_area::TextAreaHandle;
use ui::controls::text_field::TextFieldHandle;
use ui::{ContextStore, EditorRef, Scope, TextEditSnapshot, UiContext};

// ---------------------------------------------------------------- helpers

fn ui_root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn key(key: EngineKey, text: Option<char>) -> KeyInfo {
    KeyInfo {
        key,
        text,
        modifiers: KeyModifiers::default(),
    }
}

fn type_text(tree: &mut WidgetTree, id: WidgetId, text: &str) {
    for c in text.chars() {
        assert!(
            tree.invoke_on_key(id, &key(EngineKey::Character(c), Some(c))),
            "el carácter '{c}' debe consumirse"
        );
    }
}

fn press(tree: &mut WidgetTree, id: WidgetId, k: EngineKey) -> bool {
    tree.invoke_on_key(id, &key(k, None))
}

type Log = Rc<RefCell<Vec<(String, usize, Option<(usize, usize)>)>>>;

fn log_of(ev: &TextEditSnapshot) -> (String, usize, Option<(usize, usize)>) {
    (ev.text.clone(), ev.caret, ev.selection)
}

fn mount_ta_with(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    root: WidgetId,
    consume: bool,
    enter_log: Log,
    back_log: Log,
) -> TextAreaHandle {
    let mut cx = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    cx.text_area()
        .on_enter(move |_tree, ev| {
            enter_log.borrow_mut().push(log_of(ev));
            consume
        })
        .on_backspace_at_start(move |_tree, ev| {
            back_log.borrow_mut().push(log_of(ev));
        })
        .mount()
        .expect("montaje válido")
}

fn new_log() -> Log {
    Rc::new(RefCell::new(Vec::new()))
}

// ------------------------------------------------- A. builders (etapa 1)

#[test]
fn cn_on_enter_true_consume_y_entrega_snapshot() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, true, enter.clone(), back);
    h.focus(&mut tree);
    type_text(&mut tree, h.id(), "hola");
    assert!(press(&mut tree, h.id(), EngineKey::Enter));
    assert_eq!(*enter.borrow(), vec![("hola".to_string(), 4, None)]);
    assert_eq!(h.value(&tree), "hola", "Enter consumido no inserta salto");
}

#[test]
fn cn_on_enter_false_inserta_salto_normal() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, false, enter.clone(), back);
    h.focus(&mut tree);
    type_text(&mut tree, h.id(), "ab");
    press(&mut tree, h.id(), EngineKey::Enter);
    assert_eq!(enter.borrow().len(), 1);
    assert_eq!(h.value(&tree), "ab\n");
}

#[test]
fn cn_caret_del_snapshot_en_caracteres_unicode() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, true, enter.clone(), back);
    h.focus(&mut tree);
    type_text(&mut tree, h.id(), "añ😀b");
    assert!(press(&mut tree, h.id(), EngineKey::ArrowLeft));
    assert_eq!(h.caret(), 3, "caret en índice de caracteres, no bytes");
    press(&mut tree, h.id(), EngineKey::Enter);
    assert_eq!(*enter.borrow(), vec![("añ😀b".to_string(), 3, None)]);
}

#[test]
fn cn_backspace_at_start_solo_en_caret_cero_sin_seleccion() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, true, enter, back.clone());
    h.focus(&mut tree);
    type_text(&mut tree, h.id(), "abc");
    press(&mut tree, h.id(), EngineKey::Backspace);
    assert!(back.borrow().is_empty(), "no dispara con caret al final");
    assert_eq!(h.value(&tree), "ab");

    // Selección no vacía que empieza en 0: borra la selección, no dispara.
    h.set_selection(&mut tree, 0, 1);
    press(&mut tree, h.id(), EngineKey::Backspace);
    assert!(back.borrow().is_empty(), "no dispara con selección");
    assert_eq!(h.value(&tree), "b");

    // Caret en 0 sin selección: dispara y no modifica el texto.
    h.set_caret(&mut tree, 0);
    press(&mut tree, h.id(), EngineKey::Backspace);
    assert_eq!(*back.borrow(), vec![("b".to_string(), 0, None)]);
    assert_eq!(h.value(&tree), "b");

    // También en un editor vacío.
    h.set_text_and_caret(&mut tree, "", 0);
    press(&mut tree, h.id(), EngineKey::Backspace);
    assert_eq!(back.borrow().len(), 2);
    assert_eq!(back.borrow()[1], (String::new(), 0, None));
}

#[test]
fn cn_set_text_and_caret_fija_caret_en_caracteres() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, true, enter, back);
    h.focus(&mut tree);
    h.set_text_and_caret(&mut tree, "x😀yz", 2);
    assert_eq!(h.caret(), 2);
    type_text(&mut tree, h.id(), "Q");
    assert_eq!(h.value(&tree), "x😀Qyz");

    // Caret fuera de rango no debe romper: se acota al final.
    h.set_text_and_caret(&mut tree, "ab", 99);
    type_text(&mut tree, h.id(), "c");
    assert_eq!(h.value(&tree), "abc");
}

#[test]
fn cn_textfield_set_text_and_caret() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let mut cx = UiContext::new(&mut tree, &scope, root)
        .unwrap()
        .with_context_store(&store);
    let mut h: TextFieldHandle = cx.text_field().mount().unwrap();
    h.focus(&mut tree);
    h.set_text_and_caret(&mut tree, "ñandú", 1);
    type_text(&mut tree, h.id(), "-");
    assert_eq!(h.value(&tree), "ñ-andú");
}

#[test]
fn cn_ime_commit_salto_pasa_por_on_enter_y_preedit_no() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, true, enter.clone(), back);
    h.focus(&mut tree);
    type_text(&mut tree, h.id(), "hola");

    let preedit = ImeEvent::Preedit {
        text: "\n".to_string(),
        cursor: Some((0, 1)),
    };
    let _ = h.handle_ime_event(&mut tree, &preedit);
    assert!(enter.borrow().is_empty(), "el preedit no dispara on_enter");
    let _ = h.handle_ime_event(
        &mut tree,
        &ImeEvent::Preedit {
            text: String::new(),
            cursor: None,
        },
    );

    let _ = h.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string()));
    assert_eq!(enter.borrow().len(), 1, "commit \\n pasa por on_enter");
    assert_eq!(enter.borrow()[0].0, "hola");
    assert_eq!(h.value(&tree), "hola", "consumido: sin salto");
}

#[test]
fn cn_textfield_on_enter_precede_a_on_submit() {
    for consume in [true, false] {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let (scope, store) = (Scope::new(), ContextStore::new());
        let submits = Rc::new(Cell::new(0));
        let enters = Rc::new(Cell::new(0));
        let (s, e) = (submits.clone(), enters.clone());
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .unwrap()
            .with_context_store(&store);
        let mut h = cx
            .text_field()
            .on_enter(move |_t, _ev| {
                e.set(e.get() + 1);
                consume
            })
            .on_submit(move |_v: &str| s.set(s.get() + 1))
            .mount()
            .unwrap();
        h.focus(&mut tree);
        type_text(&mut tree, h.id(), "x");
        press(&mut tree, h.id(), EngineKey::Enter);
        assert_eq!(enters.get(), 1);
        assert_eq!(
            submits.get(),
            if consume { 0 } else { 1 },
            "consume={consume}"
        );
    }
}

// ------------------------------------------------ B. flujo con `view!`

static LOCK: Mutex<()> = Mutex::new(());

struct Guard {
    _l: MutexGuard<'static, ()>,
}

impl Guard {
    fn new() -> Self {
        let l = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        ui::hot::reset_kept_state_for_test();
        Self { _l: l }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        ui::hot::reset_kept_state_for_test();
    }
}

struct Bloque {
    id: u32,
    texto: Signal<String>,
    subtitulo: Signal<bool>,
    editor: EditorRef,
}

impl PartialEq for Bloque {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

fn bloque(id: u32, texto: &str) -> Arc<Bloque> {
    Arc::new(Bloque {
        id,
        texto: Signal::new(texto.to_string()),
        subtitulo: Signal::new(false),
        editor: EditorRef::new(),
    })
}

struct Notas {
    editando: Signal<bool>,
    titulo: Signal<String>,
    desc: Signal<String>,
    titulo_ref: EditorRef,
    desc_ref: EditorRef,
    bloques: Signal<Vec<Arc<Bloque>>>,
    next_id: AtomicU32,
}

fn chars_len(s: &str) -> usize {
    s.chars().count()
}

impl Notas {
    fn nuevo(textos: &[&str]) -> Arc<Self> {
        let bloques = textos
            .iter()
            .enumerate()
            .map(|(i, t)| bloque(i as u32 + 1, t))
            .collect();
        Arc::new(Self {
            editando: Signal::new(true),
            titulo: Signal::new("Mi nota".to_string()),
            desc: Signal::new(String::new()),
            titulo_ref: EditorRef::new(),
            desc_ref: EditorRef::new(),
            bloques: Signal::new(bloques),
            next_id: AtomicU32::new(textos.len() as u32 + 1),
        })
    }

    fn idx(&self, id: u32) -> Option<usize> {
        self.bloques.with(|v| v.iter().position(|b| b.id == id))
    }

    fn enter_titulo(&self, _ev: &TextEditSnapshot) -> bool {
        self.desc_ref.focus();
        true
    }

    fn enter(&self, id: u32, ev: &TextEditSnapshot) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let mut v = self.bloques.get();
        let caret = ev.caret.min(chars_len(&ev.text));
        let antes: String = ev.text.chars().take(caret).collect();
        let despues: String = ev.text.chars().skip(caret).collect();
        v[i].texto.set(antes.clone());
        v[i].editor.set_text_and_caret(antes, caret);
        let nuevo = bloque(self.next_id.fetch_add(1, Ordering::SeqCst), &despues);
        nuevo.editor.set_text_and_caret(despues, 0);
        nuevo.editor.focus();
        v.insert(i + 1, nuevo);
        self.bloques.set(v);
        true
    }

    fn backspace(&self, id: u32, ev: &TextEditSnapshot) {
        let Some(i) = self.idx(id) else { return };
        if i == 0 {
            return;
        }
        let mut v = self.bloques.get();
        let prev = Arc::clone(&v[i - 1]);
        let base = prev.texto.get();
        let caret = chars_len(&base);
        let unido = format!("{base}{}", ev.text);
        prev.texto.set(unido.clone());
        prev.editor.set_text_and_caret(unido, caret);
        prev.editor.focus();
        v.remove(i);
        self.bloques.set(v);
    }

    fn cambio(&self, id: u32) {
        let Some(i) = self.idx(id) else { return };
        let b = Arc::clone(&self.bloques.get()[i]);
        let t = b.texto.get();
        if let Some(resto) = t.strip_prefix("## ") {
            let resto = resto.to_string();
            b.subtitulo.set(true);
            b.texto.set(resto.clone());
            b.editor
                .set_text_and_caret(resto.clone(), chars_len(&resto));
        }
    }
}

fn mount_notas(
    tree: &mut WidgetTree,
    root: WidgetId,
    scope: &Scope,
    store: &ContextStore,
    m: Arc<Notas>,
) {
    let mut ui = UiContext::new(tree, scope, root)
        .unwrap()
        .with_context_store(store);
    let _ = ui::view!(ui => Column {
        key: "root",
        if m.editando {
            Column { key: "edit",
                TextField { key: "titulo", text: bind(m.titulo),
                    on_enter: action(m.enter_titulo), editor_ref: ref(m.titulo_ref) }
                TextArea { key: "desc", text: bind(m.desc), editor_ref: ref(m.desc_ref) }
                for b in m.bloques, key = b.id {
                    TextArea { key: "bloque", text: bind(b.texto),
                        on_enter: action(m.enter(b.id)),
                        on_backspace_at_start: action(m.backspace(b.id)),
                        on_change: action(m.cambio(b.id)),
                        editor_ref: ref(b.editor) }
                }
            }
        } else {
            Column { key: "read",
                Text { key: "titulo_leer", text: bind(m.titulo) }
            }
        }
    });
}

struct Env {
    _g: Guard,
    tree: WidgetTree,
    root: WidgetId,
    scope: Scope,
    _store: ContextStore,
    rt: StateRuntime,
    m: Arc<Notas>,
}

impl Env {
    fn new(textos: &[&str]) -> Self {
        let g = Guard::new();
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let m = Notas::nuevo(textos);
        mount_notas(&mut tree, root, &scope, &store, Arc::clone(&m));
        let mut env = Self {
            _g: g,
            tree,
            root,
            scope,
            _store: store,
            rt: StateRuntime::new(),
            m,
        };
        env.frame();
        env
    }

    /// Simula un frame: propaga señales y aplica solicitudes de foco/caret.
    fn frame(&mut self) {
        for _ in 0..4 {
            let _ = drain_ui(&self.rt, &mut self.tree);
            ui::focus::apply_pending(&mut self.tree);
        }
    }

    fn b(&self, i: usize) -> Arc<Bloque> {
        Arc::clone(&self.m.bloques.get()[i])
    }

    fn textos(&self) -> Vec<String> {
        self.m.bloques.get().iter().map(|b| b.texto.get()).collect()
    }

    fn enfocar(&mut self, r: &EditorRef, texto: &str, caret: usize) -> WidgetId {
        r.set_text_and_caret(texto.to_string(), caret);
        r.focus();
        self.frame();
        assert!(r.is_focused(), "el editor debe quedar enfocado");
        self.tree.focused().expect("hay foco")
    }

    fn foco(&self) -> WidgetId {
        self.tree.focused().expect("hay foco")
    }

    fn teclear(&mut self, s: &str) {
        let id = self.foco();
        type_text(&mut self.tree, id, s);
        self.frame();
    }

    fn tecla(&mut self, k: EngineKey) {
        let id = self.foco();
        press(&mut self.tree, id, k);
        self.frame();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.scope.dismount(&mut self.tree);
    }
}

#[test]
fn cn_view_enter_al_final_crea_bloque_y_lo_enfoca() {
    let mut e = Env::new(&["hola"]);
    let r = e.b(0).editor.clone();
    e.enfocar(&r, "hola", 4);
    e.tecla(EngineKey::Enter);
    assert_eq!(e.textos(), vec!["hola", ""]);
    assert!(e.b(1).editor.is_focused(), "el bloque nuevo recibe foco");
    assert!(!e.b(0).editor.is_focused());
    e.teclear("x");
    assert_eq!(e.textos(), vec!["hola", "x"]);
}

#[test]
fn cn_view_enter_en_medio_divide_con_unicode() {
    let mut e = Env::new(&["a😀bñc"]);
    let r = e.b(0).editor.clone();
    e.enfocar(&r, "a😀bñc", 2);
    e.tecla(EngineKey::Enter);
    assert_eq!(e.textos(), vec!["a😀", "bñc"]);
    assert!(e.b(1).editor.is_focused());
    e.teclear("Z");
    assert_eq!(
        e.textos(),
        vec!["a😀", "Zbñc"],
        "caret al inicio del bloque nuevo"
    );
}

#[test]
fn cn_view_backspace_en_vacio_elimina_y_enfoca_anterior_al_final() {
    let mut e = Env::new(&["hola", ""]);
    let r = e.b(1).editor.clone();
    e.enfocar(&r, "", 0);
    e.tecla(EngineKey::Backspace);
    assert_eq!(e.textos(), vec!["hola"]);
    assert!(e.b(0).editor.is_focused());
    e.teclear("!");
    assert_eq!(e.textos(), vec!["hola!"], "caret al final del anterior");
}

#[test]
fn cn_view_backspace_con_texto_une_con_el_anterior() {
    let mut e = Env::new(&["hola", "mundo"]);
    let r = e.b(1).editor.clone();
    e.enfocar(&r, "mundo", 0);
    e.tecla(EngineKey::Backspace);
    assert_eq!(e.textos(), vec!["holamundo"]);
    assert!(e.b(0).editor.is_focused());
    e.teclear("_");
    assert_eq!(e.textos(), vec!["hola_mundo"], "caret en la unión");
}

#[test]
fn cn_view_backspace_en_primer_bloque_no_hace_nada() {
    let mut e = Env::new(&["hola"]);
    let r = e.b(0).editor.clone();
    e.enfocar(&r, "hola", 0);
    e.tecla(EngineKey::Backspace);
    assert_eq!(e.textos(), vec!["hola"]);
    assert!(e.b(0).editor.is_focused());
}

#[test]
fn cn_view_prefijo_subtitulo_convierte_bloque() {
    let mut e = Env::new(&[""]);
    let r = e.b(0).editor.clone();
    e.enfocar(&r, "", 0);
    e.teclear("## ");
    assert!(e.b(0).subtitulo.get(), "## convierte en subtítulo");
    assert_eq!(e.textos(), vec![""]);
    e.teclear("Intro");
    assert_eq!(e.textos(), vec!["Intro"]);
    assert!(e.b(0).subtitulo.get());
}

#[test]
fn cn_view_enter_en_titulo_enfoca_descripcion() {
    let mut e = Env::new(&["x"]);
    let r = e.m.titulo_ref.clone();
    e.enfocar(&r, "Mi nota", 7);
    e.tecla(EngineKey::Enter);
    assert_eq!(e.m.titulo.get(), "Mi nota");
    assert!(
        e.m.desc_ref.is_focused(),
        "Enter en título pasa a descripción"
    );
    e.teclear("desc");
    assert_eq!(e.m.desc.get(), "desc");
}

#[test]
fn cn_view_toggle_leer_editar() {
    let mut e = Env::new(&["hola"]);
    let tiene_texto = |e: &Env, s: &str| {
        let mut st = vec![e.root];
        while let Some(id) = st.pop() {
            if let Paint::Text { content, .. } = e.tree.paint(id)
                && content == s
            {
                return true;
            }
            st.extend_from_slice(e.tree.children(id));
        }
        false
    };
    e.m.editando.set(false);
    e.frame();
    assert!(tiene_texto(&e, "Mi nota"), "modo lectura muestra el título");
    assert!(!e.m.titulo_ref.is_focused());

    e.m.editando.set(true);
    e.frame();
    let r = e.b(0).editor.clone();
    e.enfocar(&r, "hola", 4);
    e.tecla(EngineKey::Enter);
    assert_eq!(e.textos(), vec!["hola", ""], "editores vuelven a funcionar");
}

#[test]
fn cn_view_flujo_completo_escribir_dividir_unir() {
    let mut e = Env::new(&[""]);
    let r = e.b(0).editor.clone();
    e.enfocar(&r, "", 0);
    e.teclear("uno");
    e.tecla(EngineKey::Enter);
    e.teclear("dos");
    e.tecla(EngineKey::Enter);
    e.teclear("## Tres");
    assert_eq!(e.textos(), vec!["uno", "dos", "Tres"]);
    assert!(e.b(2).subtitulo.get());
    // Ir al inicio del tercero y unir con el segundo.
    e.tecla(EngineKey::Home);
    e.tecla(EngineKey::Backspace);
    assert_eq!(e.textos(), vec!["uno", "dosTres"]);
    assert!(e.b(1).editor.is_focused());
}

#[test]
fn cn_ime_commit_salto_sin_preedit() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let (scope, store) = (Scope::new(), ContextStore::new());
    let (enter, back) = (new_log(), new_log());
    let h = mount_ta_with(&mut tree, &scope, &store, root, true, enter.clone(), back);
    h.focus(&mut tree);
    type_text(&mut tree, h.id(), "hola");
    let consumido = h.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string()));
    eprintln!(
        "consumido={consumido} valor={:?} enter={:?}",
        h.value(&tree),
        enter.borrow()
    );
    assert_eq!(enter.borrow().len(), 1, "commit \\n pasa por on_enter");
    assert_eq!(h.value(&tree), "hola");
}
