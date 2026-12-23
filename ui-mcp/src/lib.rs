//! # ui-mcp
//!
//! Puente MCP (Model Context Protocol) sobre el motor de UI `engine`:
//! un **servidor** stdio (`ui-mcp-server`, protocolo MCP 2025-06-18
//! implementado a mano, sin rmcp ni runtime async) y un **visor** de ventana
//! (`ui-mcp-viewer`, macOS vía `engine::run`) que reciben documentos por
//! stdin (líneas JSON) y responden por stdout.
//!
//! ## Módulos
//!
//! * [`doc`] — documento declarativo (`Document`/`Node`/`Mutation`) con
//!   validación tipada y conversión a los tipos del motor
//!   (`taffy::Style` / `engine::Paint`). Es el formato que viaja por el
//!   protocolo y la copia AUTORITATIVA que mantiene el servidor.
//! * [`protocol`] — mensajes línea-JSON viewer↔server (`ToViewer` /
//!   `FromViewer`) y los helpers de IO línea a línea (flush SIEMPRE; una
//!   línea por mensaje).
//! * [`apply`] — puente documento→árbol: `rebuild` reconstruye el
//!   [`WidgetTree`](engine::WidgetTree) desde un `Document`.
//! * [`snapshot`] — inspección: `snapshot` produce el estado del árbol y de
//!   la escena como `serde_json::Value` (rects, texto, clips, scroll).
//!
//! ## Hilos
//!
//! El visor muta el árbol SOLO en el hilo UI (dentro de `on_frame`). El hilo
//! lector de stdin comunica comandos vía un buzón compartido y despierta el
//! event loop con `engine::state::Signal::set` (mutación cross-thread
//! soportada por el motor); las respuestas viajan por un canal mpsc hacia el
//! único hilo dueño de stdout.

/// Documento declarativo de UI (fuente de verdad del protocolo) con
/// validación, mutaciones tipadas y conversiones a `engine`.
pub mod doc;

/// Protocolo línea-JSON entre el servidor MCP y el visor.
pub mod protocol;

/// Reconstrucción del [`WidgetTree`](engine::WidgetTree) desde un
/// [`Document`](doc::Document).
pub mod apply;

/// Instantánea JSON del árbol y de la escena para inspección remota.
pub mod snapshot;
