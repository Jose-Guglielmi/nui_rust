//! Teclado (Fase 6): tipos neutrales de teclas, estado de modificadores y
//! ruteo al widget con foco (v1; `Tab` con bubbling v2 por ancestros).
//!
//! # Por qué neutralizar las teclas
//!
//! El resto del motor (árbol, handlers, apps) no debe depender de los tipos de
//! `winit`: [`EngineKey`] y [`KeyInfo`] son la superficie estable del teclado y
//! la traducción desde [`winit::event::KeyEvent`] vive SOLO aquí
//! ([`KeyboardState::key_info`]). Migrar de backend de ventana o añadir
//! plataformas nuevas no toca a los consumidores.
//!
//! # Modelo de routing
//!
//! * Solo se procesan **pulsaciones** (`ElementState::Pressed`): el release se
//!   descarta en [`KeyboardState::key_info`]. En Android también se descartan
//!   los repeats de `Enter`, para que mantener pulsada la tecla mientras un
//!   preedit se confirma no dispare submits adicionales; los demás repeats
//!   conservan la semántica estándar de teclado de UI.
//! * Los modificadores se guardan en [`KeyboardState`] desde
//!   `WindowEvent::ModifiersChanged` ([`KeyboardState::set_modifiers`]) y se
//!   copian en cada [`KeyInfo`].
//! * **v1 — resto de teclas, SIN bubbling**: [`route_key`] entrega la
//!   pulsación SOLO al widget con foco del [`WidgetTree`]; el handler del
//!   widget decide si la consume (devuelve `true`). Sin foco o sin handler →
//!   `false`, y la tecla se pierde: los ancestros NO la ven. Este es el
//!   contrato histórico de las teclas de edición/acción (Enter, Escape,
//!   flechas, caracteres, …) y se mantiene intacto.
//! * **v2 — SOLO `Tab`: foco → ancestros (bubbling) → navegación global**.
//!   `Tab` es especial porque es navegación ESTRUCTURAL, no una acción del
//!   widget: los *focus scopes* (el focus trap de un diálogo modal) la
//!   interceptan en el CONTENEDOR, no en cada hoja. Por eso, si el widget
//!   enfocado no consume `Tab`, [`route_key`] la burbujea por la cadena de
//!   ancestros del foco (foco → padre → … → raíz, con guards de ids vivos) y
//!   se detiene en el PRIMER ancestro que la consuma. Solo si nadie la
//!   consume corre la navegación global.
//! * **Tab (M-06)** — navegación global de foco: el widget enfocado recibe
//!   `Tab` PRIMERO (como cualquier tecla) y, si NO lo consume, se burbujea a
//!   sus ancestros; si ninguno lo consume, [`route_key`] mueve el foco al
//!   siguiente/anterior widget enfocable ([`WidgetTree::focus_next`],
//!   `Shift+Tab` = hacia atrás), con envoltura al extremo opuesto. Un widget
//!   (o un ancestro suyo, típicamente el panel del diálogo) puede CONSUMIR
//!   `Tab` para atraparlo: con el trap en el panel, `Tab` nunca sale del
//!   diálogo aunque el foco esté en un HIJO del body. Hoy la navegación es
//!   GLOBAL (`scope = None`): no existe aún el concepto de "scope de foco";
//!   los traps lo emulan consumiendo la tecla, no acotando el recorrido.
//!
//! # Prioridad de mapeo (contrato exacto)
//!
//! 1. Si `logical_key` es una tecla NOMBRADA de la lista v1 (Enter, Tab,
//!    Backspace, Delete, Escape, flechas, Home, End) → gana esa variante y el
//!    `text` se conserva tal cual (p. ej. Enter llega con `text == Some('\r')`).
//! 2. Si no, y `text` trae `'\n'` o `'\r'` → `EngineKey::Enter` con el `text`
//!    intacto: es la MISMA pulsación física de Return entregada como
//!    `Key::Character` por backends que resuelven el `KeyCharacterMap` antes
//!    que la tecla nombrada (Android/winit 0.30 `NativeActivity`). La
//!    normalización es de la TECLA, no del texto: un `Commit` IME con saltos
//!    de línea sigue siendo texto editable.
//! 3. Si no, y `text` trae al menos otro char → `EngineKey::Character` con ese
//!    primer char (cubre `Key::Space`, que llega con `text == Some(" ")`).
//! 4. Si no hay ni tecla nombrada ni `text` → `EngineKey::Other` sin `text`
//!    (F-keys, PageUp, teclas muertas, combinaciones sin texto, …). Excepción:
//!    un `Key::Character` que empiece por `'\n'`/`'\r'` también es `Enter`
//!    (cubre backends que dejan `text` a `None` en Return).
//!
//! Los tests de este módulo son 100 % CPU y NO construyen `KeyEvent`s de
//! winit (sus campos de plataforma no son cómodos de fabricar): prueban
//! modificadores, defaults, el ruteo sin foco, el bubbling de `Tab` por
//! ancestros y la tabla pura de [`engine_key`]. El mapeo de `key_info` se
//! cubre en tests de integración.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};
pub use winit::keyboard::{KeyCode, PhysicalKey};

use crate::tree::{FocusDirection, FocusReason, WidgetId, WidgetTree};

/// Tecla neutralizada del engine (independiente de winit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKey {
    /// Carácter imprimible (con su char).
    Character(char),
    /// Enter / Return.
    Enter,
    /// Tabulador.
    Tab,
    /// Retroceso.
    Backspace,
    /// Suprimir (Delete hacia delante).
    Delete,
    /// Escape.
    Escape,
    /// Flecha izquierda.
    ArrowLeft,
    /// Flecha derecha.
    ArrowRight,
    /// Flecha arriba.
    ArrowUp,
    /// Flecha abajo.
    ArrowDown,
    /// Inicio (Home).
    Home,
    /// Fin (End).
    End,
    /// Tecla reconocida pero sin acción en v1 (F-keys, PageUp, etc.).
    Other,
}

/// Modificadores activos, struct plano (sin bitflags, sin deps nuevas).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct KeyModifiers {
    /// Shift pulsado.
    pub shift: bool,
    /// Control pulsado.
    pub ctrl: bool,
    /// Alt / Option pulsado.
    pub alt: bool,
    /// Command (macOS) / Windows / Super pulsado.
    pub cmd: bool,
}

impl KeyModifiers {
    /// Desde el estado de winit ([`winit::keyboard::ModifiersState`]): usa
    /// `shift_key()`, `control_key()`, `alt_key()` y `super_key()`.
    #[must_use]
    pub fn from_winit(m: ModifiersState) -> Self {
        Self {
            shift: m.shift_key(),
            ctrl: m.control_key(),
            alt: m.alt_key(),
            cmd: m.super_key(),
        }
    }
}

/// Información de una pulsación neutralizada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    /// Tecla neutralizada (ver la prioridad de mapeo en la doc del módulo).
    pub key: EngineKey,
    /// Primer char de `event.text` si lo hubo (ej: 'a', ' ', 'ñ', '5').
    /// Con [`EngineKey::Enter`] puede ser `'\r'` (Return nombrado) o `'\n'`
    /// (Return entregado como `Key::Character`); se conserva tal cual.
    pub text: Option<char>,
    /// Modificadores activos en el momento de la pulsación.
    pub modifiers: KeyModifiers,
}

/// Pulsación para el gancho global previo al editor.
///
/// Conserva la tecla física original además de [`KeyInfo`]: en macOS, Option
/// puede convertir `E` en una tecla muerta o en otro carácter lógico antes de
/// que la aplicación procese la entrada. Los atajos físicos deben comparar
/// `physical_key`; los commits de IME siguen llegando por `WindowEvent::Ime`
/// y nunca pasan por este gancho.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreDispatchKeyInfo {
    /// Tecla neutralizada y modificadores reportados por la ventana.
    pub key: KeyInfo,
    /// Tecla física original de winit (`KeyCode::KeyE`, flechas, etc.).
    pub physical_key: PhysicalKey,
}

impl PreDispatchKeyInfo {
    /// Construye una pulsación para el hook global de pre-despacho.
    #[must_use]
    pub const fn new(key: KeyInfo, physical_key: PhysicalKey) -> Self {
        Self { key, physical_key }
    }
}

/// Convierte la identidad física en una tecla imprimible neutralizada.
///
/// Las demás teclas nombradas siguen usando `KeyInfo.key`; esta función se
/// usa solamente para que los atajos basados en letras/números no dependan
/// del carácter de salida de Option/Alt.
#[must_use]
pub fn physical_shortcut_key(key: PhysicalKey) -> Option<EngineKey> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    match code {
        KeyCode::KeyA => Some(EngineKey::Character('a')),
        KeyCode::KeyB => Some(EngineKey::Character('b')),
        KeyCode::KeyC => Some(EngineKey::Character('c')),
        KeyCode::KeyD => Some(EngineKey::Character('d')),
        KeyCode::KeyE => Some(EngineKey::Character('e')),
        KeyCode::KeyF => Some(EngineKey::Character('f')),
        KeyCode::KeyG => Some(EngineKey::Character('g')),
        KeyCode::KeyH => Some(EngineKey::Character('h')),
        KeyCode::KeyI => Some(EngineKey::Character('i')),
        KeyCode::KeyJ => Some(EngineKey::Character('j')),
        KeyCode::KeyK => Some(EngineKey::Character('k')),
        KeyCode::KeyL => Some(EngineKey::Character('l')),
        KeyCode::KeyM => Some(EngineKey::Character('m')),
        KeyCode::KeyN => Some(EngineKey::Character('n')),
        KeyCode::KeyO => Some(EngineKey::Character('o')),
        KeyCode::KeyP => Some(EngineKey::Character('p')),
        KeyCode::KeyQ => Some(EngineKey::Character('q')),
        KeyCode::KeyR => Some(EngineKey::Character('r')),
        KeyCode::KeyS => Some(EngineKey::Character('s')),
        KeyCode::KeyT => Some(EngineKey::Character('t')),
        KeyCode::KeyU => Some(EngineKey::Character('u')),
        KeyCode::KeyV => Some(EngineKey::Character('v')),
        KeyCode::KeyW => Some(EngineKey::Character('w')),
        KeyCode::KeyX => Some(EngineKey::Character('x')),
        KeyCode::KeyY => Some(EngineKey::Character('y')),
        KeyCode::KeyZ => Some(EngineKey::Character('z')),
        KeyCode::Digit1 => Some(EngineKey::Character('1')),
        KeyCode::Digit2 => Some(EngineKey::Character('2')),
        KeyCode::ArrowUp => Some(EngineKey::ArrowUp),
        KeyCode::ArrowDown => Some(EngineKey::ArrowDown),
        KeyCode::Backspace => Some(EngineKey::Backspace),
        KeyCode::Escape => Some(EngineKey::Escape),
        _ => None,
    }
}

/// Lo que el motor usa de un `KeyEvent` de winit.
pub(crate) struct RawKey<'a> {
    pub(crate) state: ElementState,
    pub(crate) repeat: bool,
    pub(crate) physical_key: PhysicalKey,
    pub(crate) logical_key: &'a Key,
    pub(crate) text: Option<&'a str>,
    pub(crate) android: bool,
}

/// Estado de teclado del engine: solo modificadores en v1.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyboardState {
    /// Últimos modificadores reportados por la ventana.
    modifiers: KeyModifiers,
}

impl KeyboardState {
    /// Estado inicial: sin modificadores activos.
    #[must_use]
    pub fn new() -> Self {
        Self {
            modifiers: KeyModifiers::default(),
        }
    }

    /// Modificadores activos actuales.
    #[must_use]
    pub fn modifiers(&self) -> KeyModifiers {
        self.modifiers
    }

    /// Actualiza los modificadores desde winit
    /// (`WindowEvent::ModifiersChanged`).
    pub fn set_modifiers(&mut self, m: KeyModifiers) {
        self.modifiers = m;
    }

    /// Convierte un [`KeyEvent`] de winit en [`KeyInfo`].
    ///
    /// Devuelve `None` si es release (solo procesamos
    /// `ElementState::Pressed`) o si no hay mapeo útil.
    ///
    /// Mapeo: `logical_key` `Key::Enter` / `Backspace` / `Tab` / `Escape` /
    /// `Delete` / `ArrowLeft` / `ArrowRight` / `ArrowUp` / `ArrowDown` /
    /// `Home` / `End` → su [`EngineKey`]; si `event.text` es `Some` y tiene
    /// primer char → ese [`EngineKey::Character`] con `text: Some(char)`
    /// (`Key::Space` llega con `text: Some(" ")` → `Character(' ')`), salvo que
    /// ese char sea `'\n'`/`'\r'` → [`EngineKey::Enter`].
    ///
    /// Prioridad: si hay `text` con char imprimible, `key` es
    /// `Character(char)` SALVO que `logical_key` sea una de las teclas
    /// nombradas de arriba (Enter/Tab/Backspace/…), en cuyo caso gana la
    /// nombrada y `text` se conserva. Si no hay `text` ni tecla nombrada →
    /// [`EngineKey::Other`] con `text: None` (o `Enter` si `logical_key` es
    /// `Key::Character` y empieza por `'\n'`/`'\r'`).
    #[must_use]
    pub fn key_info(&self, event: &KeyEvent) -> Option<KeyInfo> {
        self.translate(&RawKey {
            state: event.state,
            repeat: event.repeat,
            physical_key: event.physical_key,
            logical_key: &event.logical_key,
            text: event.text.as_deref(),
            android: cfg!(target_os = "android"),
        })
    }

    /// Lógica pura de [`Self::key_info`]: un `KeyEvent` de winit no se puede
    /// construir fuera de winit.
    pub(crate) fn translate(&self, raw: &RawKey<'_>) -> Option<KeyInfo> {
        let text = raw.text.and_then(|text| text.chars().next());
        let key = if is_tab_character(raw) {
            EngineKey::Tab
        } else {
            engine_key(raw.logical_key, text)
        };
        if ignore_keyboard_event(raw.state, raw.repeat, key, raw.android) {
            return None;
        }
        Some(KeyInfo {
            key,
            text,
            modifiers: self.modifiers,
        })
    }
}

/// ¿Es la tecla TAB entregada como el carácter que escribe?
///
/// Escritorio informa [`NamedKey::Tab`]; Android, `Key::Character("\t")`, porque
/// su mapa de caracteres asigna `'\t'` a `KEYCODE_TAB`. Decide la tecla física, no
/// el carácter: un `'\t'` pegado, del IME o de otra tecla sigue siendo texto. Y se
/// exige el carácter para respetar una TAB reasignada por el sistema.
fn is_tab_character(raw: &RawKey<'_>) -> bool {
    raw.physical_key == PhysicalKey::Code(KeyCode::Tab)
        && matches!(raw.logical_key, Key::Character(text) if text == "\t")
}

/// Ignora repeats de Enter Android: una pulsación física con preedit puede
/// confirmar y enviar en el primer down; los siguientes down del mismo hold
/// no deben convertirse en submits adicionales. Los demás repeats conservan
/// la semántica del teclado de plataforma.
const fn ignore_keyboard_event(
    state: ElementState,
    repeat: bool,
    key: EngineKey,
    android: bool,
) -> bool {
    !matches!(state, ElementState::Pressed)
        || (android && repeat && matches!(key, EngineKey::Enter))
}

/// Tecla neutralizada de una pulsación a partir de `logical_key` y del primer
/// char de `text` (si lo hay).
///
/// Prioridad (contrato del módulo):
///
/// 1. Tecla NOMBRADA v1 ([`named_engine_key`]) → su variante; gana sobre
///    `text`.
/// 2. `text` `'\n'`/`'\r'` → [`EngineKey::Enter`] (Return entregado como
///    `Key::Character`; ver prioridad de mapeo en la doc del módulo).
/// 3. `text` con otro char → [`EngineKey::Character`] (incluye `'\t'` y
///    Unicode imprimible).
/// 4. Sin `text`: `Key::Character` que empiece por `'\n'`/`'\r'` → `Enter`;
///    el resto → [`EngineKey::Other`].
///
/// Es una función PURA y privada para poder probarla sin fabricar un
/// `KeyEvent` de winit. No toca `KeyInfo::text` ni los modificadores: solo
/// decide la SEMÁNTICA de la tecla. No normaliza texto pegado o `Commit` IME.
fn engine_key(logical_key: &Key, text: Option<char>) -> EngineKey {
    if let Some(named) = named_engine_key(logical_key) {
        return named;
    }
    match text {
        Some(ch) => character_engine_key(ch),
        // `text` es opcional: si el backend entrega el retorno solo en
        // `logical_key`, se rescata como Enter. Otros chars sin `text`
        // conservan el contrato histórico (`Other`).
        None => match logical_key {
            Key::Character(chars) if is_return_char(chars.chars().next()) => EngineKey::Enter,
            _ => EngineKey::Other,
        },
    }
}

/// `EngineKey` de un char de `text`: Return (`'\n'`/`'\r'`) es la tecla
/// [`EngineKey::Enter`]; cualquier otro char es [`EngineKey::Character`].
fn character_engine_key(ch: char) -> EngineKey {
    if is_return_char(Some(ch)) {
        EngineKey::Enter
    } else {
        EngineKey::Character(ch)
    }
}

/// ¿Es el char de retorno (`'\n'` o `'\r'`)?
fn is_return_char(ch: Option<char>) -> bool {
    matches!(ch, Some('\n') | Some('\r'))
}

/// Traduce una tecla NOMBRADA de winit a [`EngineKey`]; `None` si no está en
/// la lista v1 (incluye `Key::Character`, `Key::Dead`, `Key::Unidentified`,
/// `Key::Space` y las F-keys, que caen en `Other` por la vía de `text`).
fn named_engine_key(key: &Key) -> Option<EngineKey> {
    let Key::Named(named) = key else {
        return None;
    };
    Some(match named {
        NamedKey::Enter => EngineKey::Enter,
        NamedKey::Tab => EngineKey::Tab,
        NamedKey::Backspace => EngineKey::Backspace,
        NamedKey::Delete => EngineKey::Delete,
        NamedKey::Escape => EngineKey::Escape,
        NamedKey::ArrowLeft => EngineKey::ArrowLeft,
        NamedKey::ArrowRight => EngineKey::ArrowRight,
        NamedKey::ArrowUp => EngineKey::ArrowUp,
        NamedKey::ArrowDown => EngineKey::ArrowDown,
        NamedKey::Home => EngineKey::Home,
        NamedKey::End => EngineKey::End,
        _ => return None,
    })
}

/// Rutea la pulsación al widget con foco: si hay foco y el widget tiene
/// handler de tecla o listener `Key` consumible (`tree.invoke_on_key`), lo
/// invoca y devuelve `true` si la tecla quedó consumida (cadena
/// `Internal → Component → slot`). Sin foco o sin handler → `false`… salvo
/// `Tab` (ver abajo).
///
/// # Modelo v2: `Tab` burbujea; el resto de teclas no
///
/// Orden de destinatarios:
///
/// 1. **Widget enfocado** — recibe la tecla SIEMPRE primero, sea cual sea.
/// 2. **Ancestros (SOLO `Tab`)** — si el foco no la consumió y la tecla es
///    [`EngineKey::Tab`], se recorre la cadena de ancestros del foco
///    (`foco → padre → … → raíz`, con guards de ids vivos) invocando el
///    handler de cada uno hasta que alguno la consuma
///    ([`tab_bubbles_to_ancestors`] en este módulo). Así un focus trap
///    instalado en el PANEL de un diálogo funciona con el foco en CUALQUIER
///    descendiente del body, no solo en el panel.
/// 3. **Navegación global (SOLO `Tab`)** — si nadie la consumió, el foco se
///    mueve al siguiente/anterior enfocable del árbol
///    ([`WidgetTree::focus_next`], `scope = None` = recorrido global DFS);
///    `Shift+Tab` va hacia ATRÁS y en los extremos ENVUELVE.
///
/// El resto de teclas se queda en el paso 1 (contrato v1, sin bubbling): un
/// `Enter` no consumido por el foco se pierde y los ancestros NO lo ven. Solo
/// `Tab` es especial porque es navegación estructural y la consumen los
/// focus scopes, que viven en contenedores ancestros del foco.
///
/// # Navegación con `Tab` (M-06)
///
/// El widget enfocado SIEMPRE recibe `Tab` primero. Si NO lo consume, se
/// burbujea a los ancestros; si tampoco lo consumen, el ruteo mueve el foco
/// al siguiente widget ENFOCABLE del árbol y devuelve `true` si el foco
/// cambió (la app repinta). En los extremos la navegación ENVUELVE: del
/// último al primero y del primero al último (soltar el foco y pedir el
/// candidato desde el extremo dispara los handlers `blur`/`focus` correctos,
/// ver [`WidgetTree::set_focus`]).
///
/// **Focus trap**: un widget (o su ancestro) puede consumir `Tab` (devolver
/// `true` desde su `on_key` o desde un `add_key_handler`) para atrapar el
/// foco; entonces ni el bubbling restante ni la navegación global corren. Los
/// diálogos modales implementan su trap así, en el panel. Hoy no existe
/// "scope" de foco en el recorrido: es siempre global, por eso
/// `scope = None`.
///
/// Sin widget enfocado, `Tab` enfoca el primer enfocable (o el último con
/// `Shift`); el resto de teclas siguen perdiéndose (`false`).
///
/// Mover el foco con `Tab` no reabre el teclado virtual que el usuario cerró,
/// tampoco si lo mueve un focus trap.
pub fn route_key(tree: &mut WidgetTree, info: &KeyInfo) -> bool {
    let outer = tree.replace_tab_routing(matches!(info.key, EngineKey::Tab));
    let result = catch_unwind(AssertUnwindSafe(|| route_key_inner(tree, info)));
    // Antes de relanzar un pánico de un callback: la marca nunca queda puesta.
    tree.replace_tab_routing(outer);
    result.unwrap_or_else(|payload| resume_unwind(payload))
}

fn route_key_inner(tree: &mut WidgetTree, info: &KeyInfo) -> bool {
    // Un editor que se acaba de ocultar suelta el foco antes de elegir destino.
    tree.release_hidden_focus();
    // Foco leído UNA vez: el handler del foco puede moverlo o eliminarlo, y
    // el bubbling debe partir del widget que recibió esta pulsación.
    let focused = tree.focused();
    if let Some(id) = focused
        && tree.invoke_on_key(id, info)
    {
        return true;
    }
    if !matches!(info.key, EngineKey::Tab) {
        // v1: sin bubbling. La tecla no consumida por el foco se pierde.
        return false;
    }
    if let Some(id) = focused
        && tab_bubbles_to_ancestors(tree, id, info)
    {
        return true;
    }

    let direction = if info.modifiers.shift {
        FocusDirection::Backward
    } else {
        FocusDirection::Forward
    };
    let before = tree.focused();
    // Primer intento: candidato siguiente/anterior al foco actual. Si no hay
    // (foco en el extremo y el árbol no envuelve por sí mismo), se suelta el
    // foco y se pide el candidato desde el extremo opuesto: `focus_next` con
    // foco liberado devuelve el PRIMER (Forward) o ÚLTIMO (Backward)
    // enfocable, que es exactamente la envoltura estándar de Tab.
    let next = tree.focus_next(direction, None).or_else(|| {
        tree.set_focus(None);
        tree.focus_next(direction, None)
    });
    if let Some(next) = next {
        tree.set_focus_with_reason(Some(next), FocusReason::Tab);
    }
    tree.focused() != before
}

/// Cota defensiva de saltos al burbujear `Tab`: un handler puede reparentar
/// widgets y, en teoría, crear un ciclo de padres. Un árbol corrupto pierde
/// la tecla antes que colgar el hilo del engine.
const MAX_TAB_BUBBLE_HOPS: usize = 1024;

/// Burbujea `Tab` desde `from` por su cadena de ANCESTROS (padre → … → raíz)
/// y devuelve `true` si alguno consumió la tecla.
///
/// `from` es el widget que ya recibió la tecla (el enfocado); sus ancestros
/// se visitan del más cercano al más lejano. El orden importa: el panel del
/// diálogo está más cerca del body que la raíz, así que su trap gana.
///
/// Cada handler corre con [`WidgetTree::invoke_on_key`] (take/restore, puede
/// mutar el árbol libremente), de modo que la cadena se recorre paso a paso:
/// el padre se lee ANTES de invocar y el id se revalida después, porque el
/// handler pudo eliminar el widget o a su padre. Un id muerto corta el
/// bubbling en silencio (perder un `Tab` es mejor que un pánico).
fn tab_bubbles_to_ancestors(tree: &mut WidgetTree, from: WidgetId, info: &KeyInfo) -> bool {
    if !tree.contains(from) {
        return false;
    }
    let mut current = from;
    for _ in 0..MAX_TAB_BUBBLE_HOPS {
        // `current` está vivo por construcción (validado al entrar y
        // revalidado en cada iteración): `parent` no entra en pánico.
        let Some(parent) = tree.parent(current) else {
            return false; // raíz alcanzada y nadie consumió.
        };
        if !tree.contains(parent) {
            return false; // ancestro muerto: cadena rota.
        }
        if tree.invoke_on_key(parent, info) {
            return true;
        }
        if !tree.contains(parent) {
            return false; // el handler eliminó su propio widget.
        }
        current = parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Paint;
    use crate::tree::WidgetId;
    use std::cell::Cell;
    use std::rc::Rc;
    use taffy::prelude::Style;
    use winit::keyboard::{Key, ModifiersState, NamedKey};

    #[test]
    fn modifiers_from_winit_no_flags() {
        let m = KeyModifiers::from_winit(ModifiersState::empty());
        assert_eq!(m, KeyModifiers::default());
        assert!(!m.shift && !m.ctrl && !m.alt && !m.cmd);
    }

    #[test]
    fn modifiers_from_winit_combined_flags() {
        let shift_ctrl = KeyModifiers::from_winit(ModifiersState::SHIFT | ModifiersState::CONTROL);
        assert_eq!(
            shift_ctrl,
            KeyModifiers {
                shift: true,
                ctrl: true,
                alt: false,
                cmd: false,
            }
        );

        let alt_super = KeyModifiers::from_winit(ModifiersState::ALT | ModifiersState::SUPER);
        assert_eq!(
            alt_super,
            KeyModifiers {
                shift: false,
                ctrl: false,
                alt: true,
                cmd: true,
            }
        );

        let todos = KeyModifiers::from_winit(
            ModifiersState::SHIFT
                | ModifiersState::CONTROL
                | ModifiersState::ALT
                | ModifiersState::SUPER,
        );
        assert_eq!(
            todos,
            KeyModifiers {
                shift: true,
                ctrl: true,
                alt: true,
                cmd: true,
            }
        );
    }

    #[test]
    fn keyboard_state_starts_without_modifiers() {
        let state = KeyboardState::new();
        assert_eq!(state.modifiers(), KeyModifiers::default());
        assert_eq!(state.modifiers(), KeyboardState::default().modifiers());
    }

    #[test]
    fn keyboard_state_stores_modifiers() {
        let mut state = KeyboardState::new();
        let m = KeyModifiers {
            shift: false,
            ctrl: true,
            alt: false,
            cmd: true,
        };
        state.set_modifiers(m);
        assert_eq!(state.modifiers(), m);
    }

    // ------------------------------------------------------------------
    // Mapeo puro de teclas: Return como `Key::Character('\n' | '\r')`.
    //
    // Android/winit 0.30 `NativeActivity` entrega Return como Character (el
    // `KeyCharacterMap` gana antes del named key) con `text` `"\n"`. Para el
    // motor es la MISMA tecla Enter: los `TextField` single-line ya la usan
    // para submit y un futuro TextArea decidirá insertar el salto.
    // ------------------------------------------------------------------

    fn named(key: NamedKey) -> Key {
        Key::Named(key)
    }

    fn character(text: &str) -> Key {
        Key::Character(text.into())
    }

    #[test]
    fn engine_key_maps_newline_and_carriage_return_text_to_enter() {
        assert_eq!(
            engine_key(&character("\n"), Some('\n')),
            EngineKey::Enter,
            "text '\\n' (Android) es la tecla Enter"
        );
        assert_eq!(
            engine_key(&character("\r"), Some('\r')),
            EngineKey::Enter,
            "text '\\r' (Return clásico) es la tecla Enter"
        );
    }

    #[test]
    fn engine_key_named_enter_wins_over_newline_text() {
        assert_eq!(
            engine_key(&named(NamedKey::Enter), Some('\r')),
            EngineKey::Enter
        );
        assert_eq!(
            engine_key(&named(NamedKey::Enter), Some('\n')),
            EngineKey::Enter
        );
    }

    #[test]
    fn android_enter_repeat_is_ignored_but_first_down_and_desktop_repeat_remain() {
        let routed_downs = [
            (ElementState::Pressed, false),
            (ElementState::Released, false),
            (ElementState::Pressed, true),
        ]
        .into_iter()
        .filter(|(state, repeat)| !ignore_keyboard_event(*state, *repeat, EngineKey::Enter, true))
        .count();
        assert_eq!(
            routed_downs, 1,
            "un Enter down+up con sus repeats produce un único dispatch"
        );

        assert!(
            !ignore_keyboard_event(ElementState::Pressed, false, EngineKey::Enter, true),
            "el primer down de Android sigue llegando al campo"
        );
        assert!(
            ignore_keyboard_event(ElementState::Pressed, true, EngineKey::Enter, true),
            "los down repetidos de Android no deben volver a enviar"
        );
        assert!(
            !ignore_keyboard_event(ElementState::Pressed, true, EngineKey::Enter, false),
            "no altera el comportamiento de repetición de desktop"
        );
        assert!(
            !ignore_keyboard_event(ElementState::Pressed, true, EngineKey::Character('a'), true),
            "los repeats de texto Android siguen escribiendo"
        );
        assert!(
            ignore_keyboard_event(ElementState::Released, false, EngineKey::Enter, true),
            "ACTION_UP no se convierte en una segunda pulsación"
        );
    }

    #[test]
    fn engine_key_preserves_named_priority() {
        // La normalización NO roba prioridad a las teclas nombradas.
        assert_eq!(
            engine_key(&named(NamedKey::Backspace), Some('\n')),
            EngineKey::Backspace
        );
        assert_eq!(
            engine_key(&named(NamedKey::Tab), Some('\t')),
            EngineKey::Tab
        );
    }

    #[test]
    fn engine_key_keeps_normal_and_unicode_characters() {
        assert_eq!(
            engine_key(&character("a"), Some('a')),
            EngineKey::Character('a'),
            "una letra normal sigue siendo Character"
        );
        assert_eq!(
            engine_key(&character("ñ"), Some('ñ')),
            EngineKey::Character('ñ'),
            "Unicode imprimible no se normaliza"
        );
        assert_eq!(
            engine_key(&character("😀"), Some('😀')),
            EngineKey::Character('😀'),
            "un char fuera del BMP tampoco"
        );
        assert_eq!(
            engine_key(&character(" "), Some(' ')),
            EngineKey::Character(' '),
            "Space conserva su mapeo histórico"
        );
    }

    #[test]
    fn engine_key_keeps_tab_character() {
        // Un tab que llega solo como char NO es la tecla Tab física.
        assert_eq!(
            engine_key(&character("\t"), Some('\t')),
            EngineKey::Character('\t')
        );
    }

    #[test]
    fn engine_key_newline_logical_without_text_is_enter() {
        assert_eq!(engine_key(&character("\n"), None), EngineKey::Enter);
        assert_eq!(engine_key(&character("\r"), None), EngineKey::Enter);
        // Solo se rescata Return: otras letras sin `text` siguen en `Other`.
        assert_eq!(engine_key(&character("a"), None), EngineKey::Other);
    }

    #[test]
    fn engine_key_other_without_named_or_text() {
        assert_eq!(engine_key(&named(NamedKey::F1), None), EngineKey::Other);
        assert_eq!(engine_key(&Key::Dead(Some('´')), None), EngineKey::Other);
    }

    #[test]
    fn route_key_without_focus_returns_false() {
        // Árbol vacío: no hay raíz ni foco posible.
        let mut tree = WidgetTree::new();
        let info = KeyInfo {
            key: EngineKey::Character('a'),
            text: Some('a'),
            modifiers: KeyModifiers::default(),
        };
        assert!(!route_key(&mut tree, &info));
    }

    // ------------------------------------------------------------------
    // Routing v2: `Tab` burbujea a los ancestros (focus scopes / traps).
    // ------------------------------------------------------------------

    /// `KeyInfo` de Tab con/sin Shift (los tests no fabrican `KeyEvent`s de
    /// winit: ejercitan el ruteo real de [`route_key`]).
    fn tab_info(shift: bool) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Tab,
            text: Some('\t'),
            modifiers: KeyModifiers {
                shift,
                ..KeyModifiers::default()
            },
        }
    }

    /// `KeyInfo` de Enter: tecla NO-Tab, contrato v1 (sin bubbling).
    fn enter_info() -> KeyInfo {
        KeyInfo {
            key: EngineKey::Enter,
            text: Some('\r'),
            modifiers: KeyModifiers::default(),
        }
    }

    /// Árbol `root → panel → body`, con `outside` como hermano del panel.
    ///
    /// Reproduce la jerarquía de un diálogo modal: `panel` es el ancestro
    /// donde el diálogo instala su focus trap, `body` el contenedor de
    /// contenido (el foco vive en un HIJO suyo en los tests) y `outside` el
    /// widget externo al que `Tab` escapaba con el bug. Ni `root` ni `panel`
    /// son enfocables: el orden de navegación es `body → outside`.
    fn nested_panel() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        tree.set_focusable(root, false);
        let panel = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(panel, false);
        let body = tree.create_widget(Some(panel), Style::default(), Paint::None);
        let outside = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(body, true);
        tree.set_focusable(outside, true);
        (tree, panel, body, outside)
    }

    /// El trap del scope vive en el PANEL (ancestro), no en el hijo enfocado:
    /// con el foco en un descendiente, `Tab` debe burbujear hasta el panel y
    /// ser consumido → el foco NO cambia (no escapa a `outside`).
    #[test]
    fn tab_bubbles_to_ancestor_trap() {
        let (mut tree, panel, body, outside) = nested_panel();
        tree.set_focus(Some(body));
        let hits = Rc::new(Cell::new(0u32));
        let hits_in = hits.clone();
        tree.set_on_key(
            panel,
            Box::new(move |_tree, info| {
                if info.key == EngineKey::Tab {
                    hits_in.set(hits_in.get() + 1);
                    true // trap: consume Tab y no deja navegar
                } else {
                    false
                }
            }),
        );

        assert!(
            route_key(&mut tree, &tab_info(false)),
            "el ancestro consumió Tab: la app debe repintar"
        );
        assert_eq!(
            tree.focused(),
            Some(body),
            "el foco permanece en el hijo (trap por ancestro, no escapa a {outside:?})"
        );
        assert_eq!(hits.get(), 1, "el panel recibe Tab exactamente una vez");
    }

    /// Sin handlers en la cadena de ancestros, `Tab` cae al fallback global
    /// existente: avanza al siguiente enfocable (`outside`).
    #[test]
    fn tab_without_ancestor_handler_falls_back_global() {
        let (mut tree, _panel, body, outside) = nested_panel();
        tree.set_focus(Some(body));

        assert!(
            route_key(&mut tree, &tab_info(false)),
            "la navegación global movió el foco: repaint"
        );
        assert_eq!(
            tree.focused(),
            Some(outside),
            "sin trap en ancestros, Tab navega global al siguiente enfocable"
        );
    }

    /// Contrato v1 intacto: SOLO `Tab` burbujea. Un `Enter` con el foco en un
    /// hijo NO llega al handler del ancestro; si el foco no lo consume, se
    /// pierde (no hay navegación global para teclas no-Tab).
    #[test]
    fn non_tab_keys_do_not_bubble() {
        let (mut tree, panel, body, _outside) = nested_panel();
        tree.set_focus(Some(body));
        let hits = Rc::new(Cell::new(0u32));
        let hits_in = hits.clone();
        tree.set_on_key(
            panel,
            Box::new(move |_tree, _info| {
                hits_in.set(hits_in.get() + 1);
                true
            }),
        );

        assert!(
            !route_key(&mut tree, &enter_info()),
            "Enter no consumido por el foco se pierde: no burbujea"
        );
        assert_eq!(
            hits.get(),
            0,
            "el ancestro NO ve teclas que no sean Tab (bubbling v2 = solo Tab)"
        );
        assert_eq!(tree.focused(), Some(body), "el foco no cambia");
    }

    /// `add_key_listener` en un ancestro NO consume: `Tab` sigue burbujeando
    /// hasta el fallback global. `add_key_handler` en el ancestro SÍ consume:
    /// corta el bubbling y la navegación (trap).
    #[test]
    fn listener_key_tab_bubbles_unless_handler_consumes() {
        // (a) Solo observer en el panel: se ejecuta con consumo false y Tab
        // navega globalmente (body → outside).
        let (mut tree, panel, body, outside) = nested_panel();
        tree.set_focus(Some(body));
        let seen = Rc::new(Cell::new(None::<bool>));
        let seen_in = seen.clone();
        tree.add_key_listener(
            panel,
            Box::new(move |_tree, _info, consumed| seen_in.set(Some(consumed))),
        );

        assert!(
            route_key(&mut tree, &tab_info(false)),
            "la navegación global movió el foco: repaint"
        );
        assert_eq!(seen.get(), Some(false), "el observer no consume: ve false");
        assert_eq!(
            tree.focused(),
            Some(outside),
            "sin consumidor, Tab sigue burbujeando y navega"
        );

        // (b) add_key_handler en el panel: consume Tab, corta bubbling y
        // navegación.
        let (mut tree, panel, body, outside) = nested_panel();
        tree.set_focus(Some(body));
        let hits = Rc::new(Cell::new(0u32));
        let hits_in = hits.clone();
        tree.add_key_handler(
            panel,
            Box::new(move |_tree, info| {
                let is_tab = info.key == EngineKey::Tab;
                if is_tab {
                    hits_in.set(hits_in.get() + 1);
                }
                is_tab
            }),
        );

        assert!(
            route_key(&mut tree, &tab_info(false)),
            "el ancestro consumió Tab: la app debe repintar"
        );
        assert_eq!(hits.get(), 1, "el panel recibe Tab exactamente una vez");
        assert_eq!(
            tree.focused(),
            Some(body),
            "trap: el foco permanece en el hijo y no escapa a {outside:?}"
        );
    }
}
