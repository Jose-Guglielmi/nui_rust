//! Visor de ventana para ui-mcp (binario `ui-mcp-viewer`).
//!
//! Abre una ventana real del motor (`engine::run`, SIEMPRE desde `main`,
//! main thread de macOS) y procesa comandos línea-JSON por stdin
//! ([`ToViewer`]), respondiendo por stdout
//! ([`FromViewer`]). Logs SIEMPRE por stderr
//! con prefijo `[viewer]`; stdout es EXCLUSIVO del protocolo.
//!
//! v1: `Document.title` y `Document.background` se ACEPTAN en el protocolo
//! pero NO cambian la ventana (título y clear color se fijan al arrancar,
//! vía args y defaults del motor): mutarlos en vivo exigiría APIs de
//! ventana que `engine::run` no expone al `on_frame`.
//!
//! ## Hilos
//!
//! * **main** — `engine::run` (bloquea; event loop + hilo UI).
//! * **lector de stdin** — parsea `ToViewer`; guarda el ÚLTIMO comando en
//!   un buzón compartido (coalescing: el comando anterior sin procesar se
//!   descarta) y despierta el event loop con
//!   `engine::state::Signal::<u64>::set` (mutación cross-thread soportada
//!   por el motor: el hub por defecto despierta el loop vía el proxy que
//!   `run` instala). EOF de stdin = el servidor murió → `exit(0)`.
//! * **escritor de stdout** — ÚNICO dueño de stdout: recibe
//!   [`Outbound`] por un canal mpsc (desde `on_frame` en el hilo UI),
//!   escribe una línea y FLUSHEA por mensaje. Recibir `Outbound::Exit`
//!   (tras el ack de `Shutdown`) termina el proceso limpio con `exit(0)`.
//! * **`on_frame` (hilo UI)** — drena el buzón: `LoadDoc` →
//!   [`rebuild`] + `compute_layout` + ack
//!   `Applied`; `Snapshot` → `compute_layout` +
//!   [`snapshot`](ui_mcp::snapshot) + respuesta `Snapshot`; `Ping` →
//!   `Pong`; `Shutdown` → ack `Applied` y `Outbound::Exit`. Devuelve
//!   SIEMPRE `true` (redraw encadenado: los comandos se atienden en el
//!   frame siguiente aunque el wake llegue atrasado; el motor sigue
//!   eficiente con sus dirty flags).
//!
//! ## Regla dura del applier
//!
//! La señal de versión solo se muta con `Signal::set` desde el hilo lector
//! (jamás `Signal::update` cross-thread): `set` es last-writer-wins y aquí
//! el valor no se lee para decidir — solo sirve de wake.

use std::io::{self, BufReader, Write};
use std::process;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use engine::state::Signal;
use engine::taffy::{FlexDirection, Style};
use engine::{EngineConfig, FrameInfo, Paint, WidgetTree};
use serde_json::Value;
use ui_mcp::apply::rebuild;
use ui_mcp::protocol::{FromViewer, ToViewer, read_line_message, write_line_message};
use ui_mcp::snapshot::snapshot;

/// Mensaje interno hacia el hilo escritor: un mensaje del protocolo o la
/// orden de salida limpia (garantiza que el ack de `Shutdown` se escribe y
/// flushea ANTES de `exit(0)`).
enum Outbound {
    /// Mensaje de protocolo para stdout.
    Message(FromViewer),
    /// Salir del proceso con código 0 (tras flush).
    Exit,
}

/// Título de la ventana: `--title <título>` o el default.
fn parse_title(args: impl Iterator<Item = String>) -> String {
    let mut title = String::from("ui-mcp viewer");
    let mut args = args;
    while let Some(arg) = args.next() {
        // Let-chain (edition 2024) para satisfacer collapsible_if.
        if arg == "--title"
            && let Some(value) = args.next()
        {
            title = value;
        }
    }
    title
}

fn main() {
    let title = parse_title(std::env::args().skip(1));
    eprintln!("[viewer] iniciando: title={title:?}");

    let mailbox: Arc<Mutex<Option<ToViewer>>> = Arc::new(Mutex::new(None));
    // Señal de versión: SOLO se muta con `set` desde el hilo lector. Cada
    // `set` despierta el event loop (hub por defecto del proceso).
    let version: Signal<u64> = Signal::new(0);
    let (outbound_tx, outbound_rx) = channel::<Outbound>();

    spawn_stdout_writer(outbound_rx);
    spawn_stdin_reader(Arc::clone(&mailbox), version.clone());

    // El closure `on_frame` corre en el hilo UI con `&mut WidgetTree`.
    let frame_mailbox = Arc::clone(&mailbox);
    let frame_tx = outbound_tx;
    let config = EngineConfig {
        title,
        build_ui: Some(Box::new(|tree: &mut WidgetTree| {
            // Raíz columna del visor (el motor la normaliza a 100%/100%).
            let _ = tree.create_widget(
                None,
                Style {
                    flex_direction: FlexDirection::Column,
                    ..Style::default()
                },
                Paint::None,
            );
        })),
        on_frame: Some(Box::new(
            move |tree: &mut WidgetTree, info: FrameInfo| -> bool {
                drain_mailbox(tree, info, &frame_mailbox, &frame_tx);
                true
            },
        )),
        ..EngineConfig::default()
    };

    // Bloquea el main thread (requisito de macOS para el event loop).
    if let Err(error) = engine::run(config) {
        eprintln!("[viewer] error fatal del motor: {error}");
        process::exit(1);
    }
    // Salida limpia si el loop terminó por sí solo (sin Shutdown).
    eprintln!("[viewer] event loop terminado");
    process::exit(0);
}

/// Lanza el hilo escritor: único dueño de stdout. Falla de stdout = proceso
/// termina (el protocolo queda inservible).
fn spawn_stdout_writer(receiver: Receiver<Outbound>) {
    // El spawn falla solo sin recursos del SO para un hilo: fatal de
    // arranque, no es una ruta de entrada externa.
    std::thread::Builder::new()
        .name("ui-mcp-viewer-stdout".to_string())
        .spawn(move || {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            loop {
                match receiver.recv() {
                    Ok(Outbound::Message(message)) => {
                        if let Err(error) = write_line_message(&mut out, &message) {
                            eprintln!("[viewer] stdout roto: {error}");
                            process::exit(1);
                        }
                    }
                    Ok(Outbound::Exit) => {
                        // Los mensajes previos ya se flushearon uno a uno.
                        let _ = out.flush();
                        eprintln!("[viewer] apagado limpio");
                        process::exit(0);
                    }
                    Err(_) => {
                        // Todos los senders murieron (el loop terminó).
                        process::exit(0);
                    }
                }
            }
        })
        .unwrap_or_else(|error| {
            eprintln!("[viewer] no se pudo crear el hilo de stdout: {error}");
            process::exit(1);
        });
}

/// Lanza el hilo lector de stdin: parsea `ToViewer`, coalesce en el buzón y
/// despierta el loop con `version.set`. EOF = servidor muerto → exit(0).
fn spawn_stdin_reader(mailbox: Arc<Mutex<Option<ToViewer>>>, version: Signal<u64>) {
    std::thread::Builder::new()
        .name("ui-mcp-viewer-stdin".to_string())
        .spawn(move || {
            let stdin = io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            loop {
                match read_line_message::<ToViewer, _>(&mut reader) {
                    Ok(Some(command)) => {
                        // Buzón de ÚLTIMO comando: el pendiente anterior se
                        // descarta (coalescing; el servidor nunca tiene más
                        // de una petición en vuelo sin ack).
                        {
                            let mut guard = mailbox
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            *guard = Some(command);
                        }
                        // Regla dura: SOLO `set` desde este hilo (jamás
                        // `update` cross-thread). El valor es irrelevante;
                        // sirve de wake del event loop.
                        version.set(version.get() + 1);
                    }
                    Ok(None) => {
                        eprintln!("[viewer] stdin EOF: el servidor cerró; saliendo");
                        process::exit(0);
                    }
                    Err(error) => {
                        eprintln!("[viewer] línea inválida descartada: {error}");
                    }
                }
            }
        })
        .unwrap_or_else(|error| {
            eprintln!("[viewer] no se pudo crear el hilo de stdin: {error}");
            process::exit(1);
        });
}

/// Atiende el ÚLTIMO comando pendiente (hilo UI). Los peticiones coalescidas
/// quedan sin ack a propósito: el servidor las verá como timeout.
fn drain_mailbox(
    tree: &mut WidgetTree,
    info: FrameInfo,
    mailbox: &Mutex<Option<ToViewer>>,
    outbound: &Sender<Outbound>,
) {
    let pending = mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let Some(command) = pending else {
        return;
    };
    let viewport = engine::taffy::Size {
        // La viewport del frame ya viene saneada por el motor; el max(0)
        // espeja la saneación de `compute_layout`.
        width: info.viewport[0].max(0.0),
        height: info.viewport[1].max(0.0),
    };
    match command {
        ToViewer::LoadDoc { req, doc } => {
            let widgets = rebuild(tree, &doc);
            refresh_layout(tree, viewport);
            let _ = outbound.send(Outbound::Message(FromViewer::Applied {
                req,
                revision: tree.revision(),
                widgets,
            }));
        }
        ToViewer::Snapshot { req } => {
            refresh_layout(tree, viewport);
            let snap = snapshot(tree);
            let revision = snap
                .get("revision")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| tree.revision());
            let _ = outbound.send(Outbound::Message(FromViewer::Snapshot {
                req,
                revision,
                tree: snap.get("tree").cloned().unwrap_or(Value::Null),
                scene: snap.get("scene").cloned().unwrap_or(Value::Null),
            }));
        }
        ToViewer::Ping { req } => {
            let _ = outbound.send(Outbound::Message(FromViewer::Pong { req }));
        }
        ToViewer::Shutdown { req } => {
            // Ack primero (con flush garantizado por el escritor) y DESPUÉS
            // la orden de salida: el servidor ve el Applied antes del exit.
            let _ = outbound.send(Outbound::Message(FromViewer::Applied {
                req,
                revision: tree.revision(),
                widgets: tree.len(),
            }));
            let _ = outbound.send(Outbound::Exit);
        }
    }
}

/// Re-computa el layout con la viewport del frame para que el ack/snapshot
/// reflejen el estado ya aplicado (el motor no re-computa si nada cambió:
/// `needs_layout` queda en false, así que no hay doble trabajo).
fn refresh_layout(tree: &mut WidgetTree, viewport: engine::taffy::Size<f32>) {
    if let Some(root) = tree.root() {
        tree.compute_layout(root, viewport);
    }
}
