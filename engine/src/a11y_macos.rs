//! Puente de accesibilidad para macOS: AccessKit ⇄ VoiceOver.
//!
//! # Qué hace este módulo
//!
//! El motor es un canvas propio (wgpu) sobre una `NSView` de `winit`: para
//! AppKit la ventana es UNA vista opaca, no hay jerarquía de controles que
//! VoiceOver pueda recorrer. Este módulo conecta el árbol retenido
//! ([`WidgetTree`]) con la API de accesibilidad del sistema mediante
//! [`accesskit_winit::Adapter`]:
//!
//! * **NSAccessibility / subclassing del NSView.** En macOS, `accesskit`
//!   implementa el protocolo `NSAccessibility` sobre una subclase de `NSView`
//!   que instala en la ventana de `winit` (no se "activa" AppKit: se publica
//!   el árbol por el canal estándar de accesibilidad). VoiceOver —y
//!   herramientas como Accessibility Inspector— consultan esa vista y
//!   reciben los nodos que publicamos.
//! * **VoiceOver es perezoso.** El adaptador no publica nada hasta que un
//!   lector activa la accesibilidad: en ese momento llega
//!   [`accesskit_winit::WindowEvent::InitialTreeRequested`] y hay que servir
//!   el árbol COMPLETO (con el nodo raíz). Con `with_event_loop_proxy` la
//!   petición viaja como *user event* del event loop (no se puede responder
//!   de forma síncrona en el mismo instante), así que el adaptador puede
//!   mostrar un placeholder durante un instante hasta nuestro primer
//!   `update_if_active`.
//!
//! # Requisito duro: la ventana debe estar OCULTA al crear el adaptador
//!
//! [`accesskit_winit::Adapter::with_event_loop_proxy`] **paniquea si la
//! ventana ya es visible**. El motor cumple el invariante por construcción:
//! `App::resumed` crea la ventana con `with_visible(false)` y solo llama
//! `set_visible(true)` tras el primer present confirmado
//! (`App::pending_show`, ver la doc del módulo `crate::app`). El adaptador se crea
//! justo después de crear la ventana y antes de ese primer `present`, así
//! que la precondición siempre se cumple.
//!
//! # Contrato del árbol (v1)
//!
//! | Evento del adaptador | Qué hacemos en v1 |
//! |----------------------|-------------------|
//! | `InitialTreeRequested` | Servir el árbol completo con [`serve_initial_tree`] (vía [`crate::semantics::project_semantics`]). |
//! | `ActionRequested` | Se enruta por el `SemanticStore` compartido (`NodeId → WidgetId`); click, foco, valor y acciones de scroll usan los dispatchers del árbol. |
//! | `AccessibilityDeactivated` | Suspender deltas hasta la siguiente petición de árbol completo. |
//!
//! Tras la activación, cada cambio de revisión del árbol o del store publica
//! un delta mediante `update_if_active`. En cada activación se sincroniza la
//! base del delta con el árbol completo servido al adaptador.
//!
//! # Mapeo `NodeId ⇄ WidgetId`
//!
//! Lo define [`crate::semantics::project_semantics`]: cada `WidgetId` del
//! árbol se proyecta a un `accesskit::NodeId` estable (mismo widget → mismo
//! `NodeId` entre actualizaciones). El mismo mapeo permite enrutar las
//! acciones recibidas desde el adaptador de vuelta al árbol.
//!
//! # Cobertura de tests
//!
//! El adaptador necesita un event loop real y una `NSView` viva, así que no
//! es testeable en headless: la verificación con VoiceOver activo es QA
//! manual (pendiente, documentada en la misión). Lo único puro —la
//! clasificación de eventos del adaptador— sí tiene test unitario
//! ([`is_initial_tree_request`]).

use accesskit_winit::{Adapter, Event as AccesskitEvent, WindowEvent as AccesskitWindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::Window;

use crate::app::EngineEvent;
use crate::semantics::{SemanticStore, SemanticsHandle, project_semantics};
use crate::tree::WidgetTree;

/// Crea el adaptador AccessKit para `window` y lo engancha al event loop.
///
/// `proxy` es el `EventLoopProxy<EngineEvent>` creado en `crate::app::run`
/// ANTES de correr el loop: `ActiveEventLoop` (la única referencia que existe
/// dentro de `resumed`, donde se crea la ventana) no puede crear proxies, así
/// que `App` conserva uno hasta este punto. El proxy es `Clone` y barato (un
/// canal).
///
/// # Precondición
///
/// `window` debe estar OCULTA (creada con `with_visible(false)`); el crate
/// paniquea si ya es visible. Ver la doc del módulo.
///
/// # Tipo del user event
///
/// `T = EngineEvent` gracias al `impl From<AccesskitEvent>` de más abajo: sin
/// esa conversión `with_event_loop_proxy` no compila porque el adaptador exige
/// `T: From<accesskit_winit::Event>`.
#[must_use]
pub fn create_adapter(
    event_loop: &ActiveEventLoop,
    window: &Window,
    proxy: EventLoopProxy<EngineEvent>,
) -> Adapter {
    Adapter::with_event_loop_proxy(event_loop, window, proxy)
}

/// Reenvía un evento de ventana al adaptador.
///
/// `Adapter::process_event` debe llamarse con TODOS los eventos de la ventana
/// y ANTES de que la app los maneje (contrato del crate): el adaptador filtra
/// internamente los que le interesan (foco, ocultación, cierre…) y mantiene
/// su estado de activación.
pub fn process_window_event(
    adapter: &mut Adapter,
    window: &Window,
    event: &winit::event::WindowEvent,
) {
    adapter.process_event(window, event);
}

/// Sirve el árbol semántico completo al adaptador (solo si está activo).
///
/// `update_if_active` no hace nada si VoiceOver no ha inicializado el árbol;
/// si está activo, ejecuta el closure y aplica el [`accesskit::TreeUpdate`]
/// resultante. Con `with_event_loop_proxy` el crate exige que la PRIMERA
/// actualización contenga el árbol completo — exactamente lo que produce
/// [`project_semantics`] sobre el árbol retenido.
pub fn serve_initial_tree(
    adapter: &mut Adapter,
    tree: &WidgetTree,
    store: &SemanticStore,
    scale_factor: f64,
) {
    adapter.update_if_active(|| {
        let mut update = project_semantics(tree, store);
        // AccessKit coordinates are physical pixels. The macOS adapter maps
        // them to AppKit points by dividing by the backing scale factor.
        crate::semantics::scale_tree_update_bounds(&mut update, scale_factor, [0.0, 0.0]);
        update
    });
}

/// Prepara el delta de un frame con la misma escala que el árbol inicial.
/// La comparación se hace en coordenadas lógicas antes de aplicar la escala.
pub(crate) fn frame_update(
    handle: &SemanticsHandle,
    tree: &WidgetTree,
    scale_factor: f64,
) -> accesskit::TreeUpdate {
    let mut update = handle.publish_tree(tree);
    crate::semantics::scale_tree_update_bounds(&mut update, scale_factor, [0.0, 0.0]);
    update
}

/// Envía el delta solo cuando el adaptador está activo.
pub(crate) fn send_frame_update(adapter: &mut Adapter, update: accesskit::TreeUpdate) {
    adapter.update_if_active(move || update);
}

/// Sincroniza la base incremental con el árbol completo de una activación.
pub(crate) fn sync_initial_snapshot(handle: &SemanticsHandle, tree: &WidgetTree) {
    let _ = handle.publish_tree(tree);
}

/// `true` si el evento pide el árbol inicial (activación de VoiceOver).
///
/// Helper puro (sin ventana ni adaptador) para que el handler de
/// `App::user_event` y su test compartan una única definición.
#[must_use]
pub fn is_initial_tree_request(kind: &AccesskitWindowEvent) -> bool {
    matches!(kind, AccesskitWindowEvent::InitialTreeRequested)
}

/// Convierte un evento del adaptador en user event del event loop del motor.
///
/// Es el pegamento que exige `Adapter::with_event_loop_proxy`
/// (`T: From<accesskit_winit::Event>`) para entregar las peticiones de
/// accesibilidad en el hilo UI a través de `EngineEvent::A11y`.
impl From<AccesskitEvent> for EngineEvent {
    fn from(event: AccesskitEvent) -> Self {
        Self::A11y(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_updates_include_changed_field_value_after_activation() {
        use crate::listeners::ListenerPhase;
        use crate::semantics::{SemanticInfo, SemanticRole};
        use crate::text_field::{TextField, TextFieldOpts};
        use crate::tree::Paint;
        use std::rc::Rc;

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, crate::taffy::Style::default(), Paint::None);
        let field = Rc::new(TextField::new(&mut tree, root, TextFieldOpts::default()));
        let id = field.widget();
        let handle = SemanticsHandle::new();
        handle.with_store_mut(|store| {
            store.set_semantic(
                id,
                SemanticInfo::new(SemanticRole::TextField, "Nuevo").with_value(""),
            );
        });
        let writer = handle.clone();
        let _listener = Rc::clone(&field).add_change_listener(
            &mut tree,
            ListenerPhase::Component,
            Box::new(move |_, _, value| writer.set_text_value(id, value)),
        );

        let initial = frame_update(&handle, &tree, 2.0);
        let node_id = handle.with_store(|store| store.node_id(id).unwrap());
        assert_eq!(
            initial
                .nodes
                .iter()
                .find(|(node, _)| *node == node_id)
                .unwrap()
                .1
                .value(),
            Some("")
        );
        sync_initial_snapshot(&handle, &tree);
        for ch in "abc".chars() {
            let key = crate::keyboard::KeyInfo {
                key: crate::keyboard::EngineKey::Character(ch),
                text: Some(ch),
                modifiers: crate::keyboard::KeyModifiers::default(),
            };
            assert!(tree.invoke_on_key(id, &key));
        }
        let edited = frame_update(&handle, &tree, 2.0);
        assert!(edited.tree.is_none());
        assert_eq!(
            edited
                .nodes
                .iter()
                .find(|(node, _)| *node == node_id)
                .unwrap()
                .1
                .value(),
            Some("abc")
        );
        let backspace = crate::keyboard::KeyInfo {
            key: crate::keyboard::EngineKey::Backspace,
            text: None,
            modifiers: crate::keyboard::KeyModifiers::default(),
        };
        assert!(tree.invoke_on_key(id, &backspace));
        let deleted = frame_update(&handle, &tree, 2.0);
        assert_eq!(
            deleted
                .nodes
                .iter()
                .find(|(node, _)| *node == node_id)
                .unwrap()
                .1
                .value(),
            Some("ab")
        );

        // La activación puede llegar entre frames. La base anterior no debe
        // ocultar un cambio que vuelva al valor previo a esa activación.
        field.set_value(&mut tree, "intermedio");
        sync_initial_snapshot(&handle, &tree);
        field.set_value(&mut tree, "ab");
        let reactivated = frame_update(&handle, &tree, 2.0);
        assert_eq!(
            reactivated
                .nodes
                .iter()
                .find(|(node, _)| *node == node_id)
                .unwrap()
                .1
                .value(),
            Some("ab")
        );
    }

    #[test]
    fn initial_tree_request_is_recognized() {
        // La activación solicita siempre un árbol completo.
        assert!(is_initial_tree_request(
            &AccesskitWindowEvent::InitialTreeRequested
        ));
        // Desactivación y acciones no se confunden con una petición de árbol.
        assert!(!is_initial_tree_request(
            &AccesskitWindowEvent::AccessibilityDeactivated
        ));
    }
}
