//! Tests de integración CPU-side para edición de texto, campo de texto y
//! portapapeles del engine.
//!
//! No requieren GPU ni ventana: ejercitan la lógica pura de
//! `engine::text_edit` (índices de CHAR, UTF-8, selección y atajos), el widget
//! `engine::text_field` sobre un `WidgetTree` real (handlers de click, tecla,
//! foco y blur) y `engine::clipboard` cuando el entorno lo soporta.
//!
//! Todos los índices de cursor/selección son índices de CHAR (no de byte).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use engine::clipboard::Clipboard;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::text_edit::{EditAction, TextEditState};
use engine::text_field::{TextField, TextFieldOpts};
use engine::{Paint, WidgetTree, route_key, taffy};

// ---------------------------------------------------------------------------
// Helpers de construcción de pulsaciones neutralizadas.
// ---------------------------------------------------------------------------

/// Pulsación de un carácter imprimible con los modificadores indicados.
fn key_char(ch: char, modifiers: KeyModifiers) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(ch),
        text: Some(ch),
        modifiers,
    }
}

/// Pulsación de Enter tal y como la entrega winit (`text == Some('\r')`).
fn key_enter() -> KeyInfo {
    KeyInfo {
        key: EngineKey::Enter,
        text: Some('\r'),
        modifiers: KeyModifiers::default(),
    }
}

/// Modificadores con Command/Super activo (macOS).
fn cmd() -> KeyModifiers {
    KeyModifiers {
        cmd: true,
        ..KeyModifiers::default()
    }
}

/// Modificadores con Control activo.
fn ctrl() -> KeyModifiers {
    KeyModifiers {
        ctrl: true,
        ..KeyModifiers::default()
    }
}

/// Crea un `WidgetTree` con una raíz vacía y devuelve el id de la raíz.
fn tree_with_root() -> (WidgetTree, engine::WidgetId) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, taffy::Style::default(), Paint::None);
    (tree, root)
}

// ---------------------------------------------------------------------------
// Estado puro (`TextEditState` / `EditAction`).
// ---------------------------------------------------------------------------

/// 1. Flujo de escritura: `with_text` deja el cursor al final (move_end
///    implícito) y `insert_str` añade al final moviendo el cursor con el
///    texto.
#[test]
fn estado_puro_flujo_escritura() {
    let mut state = TextEditState::with_text("Ana");
    assert_eq!(
        state.text(),
        "Ana",
        "with_text debe fijar el contenido inicial"
    );
    assert_eq!(
        state.cursor(),
        3,
        "with_text debe dejar el cursor al final (move_end implícito)"
    );
    assert_eq!(
        state.selection(),
        None,
        "with_text no debe crear una selección"
    );

    state.insert_str("!");
    assert_eq!(state.text(), "Ana!", "insertar al final debe concatenar");
    assert_eq!(
        state.cursor(),
        4,
        "el cursor debe quedar tras el texto insertado"
    );
}

/// 2. UTF-8: los índices son de CHAR, no de byte. Con "jalapeño" (8 chars),
///    retroceder 3 posiciones deja el cursor tras 'e' (índice 5) e insertar
///    'X' produce "jalapXeño" (9 chars: la 'ñ' cuenta 1). Retroceder el
///    cursor hasta quedar tras la 'ñ' y hacer backspace debe borrar la 'ñ'
///    COMPLETA (2 bytes), nunca un byte suelto.
#[test]
fn estado_puro_cursor_en_medio_con_utf8() {
    let mut state = TextEditState::with_text("jalapeño");
    assert_eq!(
        state.text().chars().count(),
        8,
        "'jalapeño' debe medir 8 chars (la 'ñ' es 1 char)"
    );
    assert_eq!(state.cursor(), 8, "with_text deja el cursor al final");

    // 8 → 7 → 6 → 5: el cursor queda tras 'e' (índice de char 5).
    state.move_left(false);
    state.move_left(false);
    state.move_left(false);
    assert_eq!(
        state.cursor(),
        5,
        "3 retrocesos desde el final deben dejar el cursor en el índice 5"
    );

    state.insert_str("X");
    assert_eq!(
        state.text(),
        "jalapXeño",
        "insertar 'X' en el índice 5 debe dar 'jalapXeño'"
    );
    assert_eq!(
        state.text().chars().count(),
        9,
        "el texto debe medir 9 chars: la 'ñ' sigue contando 1"
    );

    // Cursor tras la 'ñ' (índice 8 en "jalapXeño": j a l a p X e ñ o).
    state.move_right(false);
    state.move_right(false);
    assert_eq!(state.cursor(), 8, "el cursor debe quedar tras la 'ñ'");

    state.backspace();
    assert_eq!(
        state.text(),
        "jalapXeo",
        "backspace tras la 'ñ' debe borrar la 'ñ' completa, no un byte"
    );
    assert_eq!(
        state.text().chars().count(),
        8,
        "borrar la 'ñ' debe reducir el conteo de chars en exactamente 1"
    );
}

/// 3. Selección con Shift: con "abcde" y cursor al final, dos
///    `move_left(true)` producen la selección (3, 5). `insert_str` reemplaza
///    el rango seleccionado y `deselect` limpia la selección.
#[test]
fn estado_puro_seleccion_shift() {
    let mut state = TextEditState::with_text("abcde");
    state.move_end(false);

    state.move_left(true);
    state.move_left(true);
    assert_eq!(
        state.selection(),
        Some((3, 5)),
        "dos move_left(extend=true) desde el final deben seleccionar (3, 5)"
    );

    state.insert_str("XY");
    assert_eq!(
        state.text(),
        "abcXY",
        "insert_str debe reemplazar el rango seleccionado"
    );
    assert_eq!(state.cursor(), 5, "el cursor debe quedar tras 'XY'");

    state.deselect();
    assert_eq!(
        state.selection(),
        None,
        "deselect debe limpiar la selección"
    );
}

/// 4. Atajos de teclado vía `apply_key`:
///    * cmd+c sin selección → `EditAction::None` (no hay nada que copiar).
///    * cmd+a (y ctrl+a) → selección completa + `EditAction::Changed`.
///    * cmd+x con selección → `EditAction::Cut(texto)` y el estado queda
///      vacío en ese rango.
///    * cmd+v → `EditAction::Paste` SIN mutar el estado.
///    * Enter → `EditAction::None` (el Enter lo gestiona el campo, no la
///      edición).
#[test]
fn estado_puro_shortcuts() {
    // cmd+c sin selección → None.
    let mut state = TextEditState::with_text("abc");
    let action = state.apply_key(&key_char('c', cmd()));
    assert!(
        matches!(action, EditAction::None),
        "cmd+c sin selección debe devolver EditAction::None"
    );
    assert_eq!(state.text(), "abc", "cmd+c no debe mutar el texto");

    // cmd+a → selección completa + Changed.
    let action = state.apply_key(&key_char('a', cmd()));
    assert!(
        matches!(action, EditAction::Changed),
        "cmd+a debe devolver EditAction::Changed"
    );
    assert_eq!(
        state.selection(),
        Some((0, 3)),
        "cmd+a debe seleccionar todo el texto"
    );

    // cmd+x con selección → Cut("abc") y el rango queda vacío.
    let action = state.apply_key(&key_char('x', cmd()));
    match action {
        EditAction::Cut(texto) => {
            assert_eq!(texto, "abc", "cmd+x debe cortar el texto seleccionado")
        }
        _ => panic!("cmd+x con selección debe devolver EditAction::Cut"),
    }
    assert_eq!(state.text(), "", "cmd+x debe vaciar el rango cortado");

    // ctrl+a (sin cmd) también selecciona todo.
    let mut state_ctrl = TextEditState::with_text("xyz");
    let action = state_ctrl.apply_key(&key_char('a', ctrl()));
    assert!(
        matches!(action, EditAction::Changed),
        "ctrl+a (sin cmd) debe devolver EditAction::Changed"
    );
    assert_eq!(
        state_ctrl.selection(),
        Some((0, 3)),
        "ctrl+a (sin cmd) también debe seleccionar todo"
    );

    // cmd+v → Paste sin mutar el estado (el pegado lo aplica el campo).
    let mut state_paste = TextEditState::with_text("hola");
    let action = state_paste.apply_key(&key_char('v', cmd()));
    assert!(
        matches!(action, EditAction::Paste),
        "cmd+v debe devolver EditAction::Paste"
    );
    assert_eq!(
        state_paste.text(),
        "hola",
        "cmd+v no debe mutar el estado: solo señala la intención de pegar"
    );

    // Enter → None (no es una acción de edición de texto).
    let action = state_paste.apply_key(&key_enter());
    assert!(
        matches!(action, EditAction::None),
        "Enter debe devolver EditAction::None en el estado puro"
    );
}

// ---------------------------------------------------------------------------
// Campo de texto (`TextField`) sobre un `WidgetTree` real.
// ---------------------------------------------------------------------------

/// 5. Flujo completo de teclado: el `TextField` registra su handler de tecla
///    y, al invocarlo con 'H', 'o', 'l', 'a', edita el estado y sincroniza el
///    paint sin pánico. `text()` refleja "Hola".
#[test]
fn campo_flujo_completo_teclado() {
    let (mut tree, root) = tree_with_root();
    let campo = TextField::new(&mut tree, root, TextFieldOpts::default());
    tree.set_focus(Some(campo.widget()));

    for ch in ['H', 'o', 'l', 'a'] {
        let consumida = tree.invoke_on_key(campo.widget(), &key_char(ch, KeyModifiers::default()));
        assert!(
            consumida,
            "el TextField debe consumir el carácter imprimible '{ch}'"
        );
    }

    assert_eq!(
        campo.text(),
        "Hola",
        "el handler registrado por TextField debe reflejar el texto tecleado"
    );
}

/// 6. Enter dispara `on_enter` exactamente una vez y la tecla se reporta como
///    consumida por `route_key` (que delega en `invoke_on_key` del widget con
///    foco).
#[test]
fn campo_enter_dispara_on_enter() {
    let (mut tree, root) = tree_with_root();

    let contador = Rc::new(Cell::new(0u32));
    let contador_handler = Rc::clone(&contador);
    let campo = TextField::new(
        &mut tree,
        root,
        TextFieldOpts {
            on_enter: Some(Box::new(move |_tree: &mut WidgetTree| {
                contador_handler.set(contador_handler.get() + 1);
            })),
            ..TextFieldOpts::default()
        },
    );
    tree.set_focus(Some(campo.widget()));

    assert!(
        route_key(&mut tree, &key_enter()),
        "route_key debe devolver true: el TextField consume Enter"
    );
    assert_eq!(
        contador.get(),
        1,
        "on_enter debe invocarse exactamente una vez al pulsar Enter"
    );
}

/// 7. Una tecla no gestionada (`EngineKey::Other` sin modificadores) no la
///    consume el TextField: `invoke_on_key` devuelve false.
#[test]
fn campo_tecla_no_consumida_devuelve_false() {
    let (mut tree, root) = tree_with_root();
    let campo = TextField::new(&mut tree, root, TextFieldOpts::default());
    tree.set_focus(Some(campo.widget()));

    let info = KeyInfo {
        key: EngineKey::Other,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(
        !tree.invoke_on_key(campo.widget(), &info),
        "una tecla Other sin modificadores no debe ser consumida por el campo"
    );
}

/// 8. Foco y blur: `set_focus(Some(campo))` dispara el handler de foco y
///    `set_focus(None)` el de blur; ambos corren sin pánico y el árbol queda
///    sin foco.
#[test]
fn campo_focus_y_blur_sin_panico() {
    let (mut tree, root) = tree_with_root();
    let campo = TextField::new(&mut tree, root, TextFieldOpts::default());

    tree.set_focus(Some(campo.widget()));
    assert_eq!(
        tree.focused(),
        Some(campo.widget()),
        "tras set_focus(Some(..)) el campo debe estar enfocado"
    );

    tree.set_focus(None);
    assert_eq!(
        tree.focused(),
        None,
        "set_focus(None) debe dejar el árbol sin foco"
    );
}

/// 9. El estado interno es accesible: el `Rc<RefCell<TextEditState>>` que
///    devuelve `state()` refleja el texto tecleado y coincide con `text()`.
#[test]
fn campo_click_y_estado_accesible() {
    let (mut tree, root) = tree_with_root();
    let campo = TextField::new(&mut tree, root, TextFieldOpts::default());
    tree.set_focus(Some(campo.widget()));

    for ch in "estado".chars() {
        assert!(
            tree.invoke_on_key(campo.widget(), &key_char(ch, KeyModifiers::default())),
            "el campo debe consumir el carácter '{ch}'"
        );
    }

    let state = campo.state();
    assert_eq!(
        state.borrow().text(),
        "estado",
        "el estado compartido del campo debe reflejar el texto tecleado"
    );
    assert_eq!(
        campo.text(),
        state.borrow().text(),
        "text() debe coincidir con el texto del estado compartido"
    );
}

// ---------------------------------------------------------------------------
// Portapapeles (`Clipboard`).
// ---------------------------------------------------------------------------

/// 10. Roundtrip de portapapeles condicional al entorno:
///     * Si `Clipboard::new()` es `Ok`, `set_text`/`get_text` deben conservar
///       un sentinel único (sufijo de nanosegundos, sin asumir un
///       portapapeles vacío).
///     * Si es `Err` (entorno headless), se retorna temprano con un
///       comentario: no hay nada que verificar.
///
///     Con el sentinel ya en el portapapeles, se valida además la integración
///     del campo: cmd+a + cmd+x copia al portapapeles el texto seleccionado y
///     deja el campo vacío.
#[test]
fn clipboard_roundtrip_condicional() {
    let mut clipboard = match Clipboard::new() {
        Ok(clipboard) => clipboard,
        Err(_) => {
            // Entorno sin portapapeles (headless): el roundtrip no aplica.
            return;
        }
    };

    // Sentinel único: no asumimos que el portapapeles estaba vacío ni que
    // otro test no lo haya usado (nanos desde la epoch).
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sentinel = format!("prueba-clipboard-ñ-{nanos}");

    clipboard
        .set_text(sentinel.clone())
        .expect("set_text debe funcionar con un Clipboard recién creado");
    assert_eq!(
        clipboard
            .get_text()
            .expect("get_text debe funcionar tras set_text"),
        sentinel,
        "el portapapeles debe conservar el sentinel escrito (roundtrip)"
    );

    // Integración con TextField: el campo usa el MISMO portapapeles.
    let clipboard_rc = Rc::new(RefCell::new(clipboard));
    let (mut tree, root) = tree_with_root();
    let campo = TextField::new(
        &mut tree,
        root,
        TextFieldOpts {
            clipboard: Some(Rc::clone(&clipboard_rc)),
            ..TextFieldOpts::default()
        },
    );
    tree.set_focus(Some(campo.widget()));

    for ch in "corte".chars() {
        assert!(
            tree.invoke_on_key(campo.widget(), &key_char(ch, KeyModifiers::default())),
            "el campo debe consumir el carácter '{ch}'"
        );
    }

    assert!(
        tree.invoke_on_key(campo.widget(), &key_char('a', cmd())),
        "cmd+a debe ser consumido por el campo"
    );
    assert!(
        tree.invoke_on_key(campo.widget(), &key_char('x', cmd())),
        "cmd+x debe ser consumido por el campo"
    );

    assert_eq!(
        clipboard_rc
            .borrow_mut()
            .get_text()
            .expect("get_text debe funcionar tras cmd+x"),
        "corte",
        "cmd+x debe copiar al portapapeles el texto seleccionado"
    );
    assert_eq!(campo.text(), "", "cmd+x debe vaciar el contenido del campo");
}
