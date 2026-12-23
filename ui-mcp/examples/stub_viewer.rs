//! Stub del visor para los tests E2E SIN ventana (`examples/stub_viewer.rs`).
//!
//! Implementa el protocolo línea-JSON del visor
//! ([`ToViewer`](ui_mcp::protocol::ToViewer) por stdin →
//! [`FromViewer`](ui_mcp::protocol::FromViewer) por stdout) SIN motor ni
//! ventana. Sustituye a `ui-mcp-viewer` en `tests/server_e2e.rs` vía la env
//! `UI_MCP_VIEWER_PATH`, de modo que el servidor real se ejercita de punta
//! a punta (spawn del hijo, correlación por `req`, timeout, respawn y
//! shutdown) sin abrir una ventana.
//!
//! Modos por variable de entorno (el stub los hereda del servidor, que a su
//! vez los hereda del test):
//!
//! * `STUB_DIE=1` — muere con `exit(1)` al ARRANCAR, sin leer nada:
//!   ejercita "spawn ok pero el viewer muere enseguida".
//! * `STUB_DIE_ON_TITLE=<título>` — cuando llega un `load_doc` cuyo
//!   `Document.title` coincide, muere con `exit(1)` SIN ack: muerte a mitad
//!   de sesión para probar el respawn perezoso del servidor.
//! * `STUB_SILENT=1` — lee comandos y NO responde nunca: ejercita el
//!   timeout de 10 s del servidor.
//!
//! Comportamiento normal:
//!
//! * `load_doc` → `Applied` con `widgets` = nodos del documento (DFS) y
//!   `revision` incremental; el documento queda como el VIGENTE.
//! * `snapshot` → `Snapshot` sintético (sin `WidgetTree`): el árbol/escena
//!   incluyen `doc_title` y `title_text` (texto del nodo `"title"`) del
//!   documento vigente para que el E2E verifique QUÉ documento tiene
//!   cargado el servidor tras un respawn.
//! * `ping` → `Pong`; `shutdown` → ack `Applied` flusheado + `exit(0)`
//!   (mismo contrato que el visor real: ack ANTES de salir).
//! * EOF en stdin → `exit(0)` limpio.
//!
//! Logs SIEMPRE por stderr con prefijo `[stub]`; stdout es EXCLUSIVO del
//! protocolo (una línea JSON por mensaje, con flush garantizado por
//! [`write_line_message`](ui_mcp::protocol::write_line_message)).

use std::io::{self, BufReader};
use std::process;

use serde_json::json;
use ui_mcp::doc::{Document, Node, PaintSpec};
use ui_mcp::protocol::{FromViewer, ToViewer, read_line_message, write_line_message};

fn main() {
    if std::env::var("STUB_DIE").as_deref() == Ok("1") {
        eprintln!("[stub] STUB_DIE=1: muriendo al arranque");
        process::exit(1);
    }
    let die_on_title = std::env::var("STUB_DIE_ON_TITLE").ok();
    let silent = std::env::var("STUB_SILENT").as_deref() == Ok("1");

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();

    let mut current: Option<Document> = None;
    let mut revision: u64 = 0;

    eprintln!("[stub] iniciando (silent={silent}, die_on_title={die_on_title:?})");

    loop {
        let command = match read_line_message::<ToViewer, _>(&mut reader) {
            Ok(Some(command)) => command,
            Ok(None) => {
                eprintln!("[stub] stdin EOF: saliendo limpio");
                process::exit(0);
            }
            Err(error) => {
                eprintln!("[stub] línea inválida descartada: {error}");
                continue;
            }
        };
        let req = command.req();
        eprintln!("[stub] comando recibido (req={req})");

        if silent {
            eprintln!("[stub] STUB_SILENT=1: NO respondo (req={req})");
            continue;
        }

        // Muerte a mitad de sesión: el load_doc con el título marcador muere
        // SIN ack (el servidor debe verlo como "viewer died", no como
        // Applied).
        let marker = die_on_title.as_deref();
        if let ToViewer::LoadDoc { doc, .. } = &command
            && marker.is_some_and(|title| doc.title.as_deref() == Some(title))
        {
            eprintln!("[stub] load_doc marcador (req={req}): muriendo SIN ack");
            process::exit(1);
        }

        match command {
            ToViewer::LoadDoc { req, doc } => {
                let widgets = count_widgets(&doc.root);
                revision += 1;
                eprintln!("[stub] load_doc req={req}: widgets={widgets}, revision={revision}");
                current = Some(*doc);
                let response = FromViewer::Applied {
                    req,
                    revision,
                    widgets,
                };
                write_or_die(&mut out, &response);
            }
            ToViewer::Snapshot { req } => {
                let response = synthetic_snapshot(req, current.as_ref(), revision);
                write_or_die(&mut out, &response);
            }
            ToViewer::Ping { req } => {
                eprintln!("[stub] ping req={req} → pong");
                write_or_die(&mut out, &FromViewer::Pong { req });
            }
            ToViewer::Shutdown { req } => {
                // Ack PRIMERO (flusheado por write_line_message) y después
                // exit(0): el servidor ve el Applied antes de la salida,
                // igual que el visor real.
                let widgets = current.as_ref().map_or(1, |doc| count_widgets(&doc.root));
                eprintln!("[stub] shutdown req={req}: ack + exit(0)");
                write_or_die(
                    &mut out,
                    &FromViewer::Applied {
                        req,
                        revision,
                        widgets,
                    },
                );
                process::exit(0);
            }
        }
    }
}

/// Escribe una respuesta por stdout o muere (stdout roto es fatal para el
/// protocolo, igual que en el visor real).
fn write_or_die(out: &mut io::StdoutLock<'_>, response: &FromViewer) {
    if let Err(error) = write_line_message(out, response) {
        eprintln!("[stub] stdout roto: {error}");
        process::exit(1);
    }
}

/// Cantidad de nodos del subárbol (raíz incluida): el "widgets" que el
/// servidor reporta tras un `load_doc` real.
fn count_widgets(node: &Node) -> usize {
    1 + node.children.iter().map(count_widgets).sum::<usize>()
}

/// Texto del nodo con esa clave (None si no existe o su paint no es texto).
fn find_text(node: &Node, key: &str) -> Option<String> {
    if node.key == key {
        if let PaintSpec::Text { text, .. } = &node.paint {
            return Some(text.clone());
        }
        return None;
    }
    node.children.iter().find_map(|child| find_text(child, key))
}

/// Snapshot sintético sin motor: un nodo con los marcadores del documento
/// vigente (`doc_title` y `title_text`) y una escena vacía con los mismos
/// marcadores. La forma replica los campos que el E2E inspecciona del
/// snapshot real (`revision`, `tree` lista no vacía, `scene` objeto con
/// `rects`/`text_spans`).
fn synthetic_snapshot(req: u64, current: Option<&Document>, revision: u64) -> FromViewer {
    let (doc_title, title_text, widgets) = match current {
        Some(doc) => (
            doc.title.clone(),
            find_text(&doc.root, "title"),
            count_widgets(&doc.root),
        ),
        None => (None, None, 0),
    };
    eprintln!("[stub] snapshot req={req}: doc_title={doc_title:?}, title_text={title_text:?}");
    FromViewer::Snapshot {
        req,
        revision,
        tree: json!([{
            "ordinal": 0,
            "parent": null,
            "label": "stub-synthetic",
            "widgets": widgets,
            "doc_title": doc_title,
        }]),
        scene: json!({
            "rects": [],
            "text_spans": [],
            "doc_title": doc_title,
            "title_text": title_text,
        }),
    }
}
