//! Ejemplo interactivo de un canvas espacial mínimo.
//!
//! ```text
//! cargo run --locked -p engine --example canvas_editor
//! ```
//!
//! La UI es una columna: toolbar con los botones `Nuevo`/`Borrar`,
//! `Deshacer`/`Rehacer`, el recuento/selección y una ayuda breve; debajo, un
//! canvas relativo que se llena con el espacio restante. Cada elemento es un
//! widget ABSOLUTO de color dentro del canvas (el `CanvasStore` del motor solo
//! guarda segmentos de línea y no sirve como modelo de rectángulos editables).
//!
//! Controles:
//!
//! * `Nuevo` crea un elemento, lo selecciona, le da el foco y lo apila como
//!   último hijo (z más alto).
//! * Click sobre un elemento lo selecciona y le da el foco; click en un hueco
//!   del canvas limpia selección y deja el foco en el canvas.
//! * Arrastrar un elemento lo mueve con `base + total` (delta acumulado desde
//!   el `Started`), clampeado a `[0, max(canvas - tamaño, 0)]`. `Cancelled`
//!   revierte a la base y termina el gesto. Solo un `Ended` que cambia la
//!   posición crea UNA entrada de historial.
//! * `Borrar` o `Supr` eliminan solo la selección del modelo y del árbol; el
//!   foco queda en el canvas para poder deshacer de inmediato. Sin selección
//!   ambas acciones son no-op.
//! * `Deshacer`/`Rehacer` y `Cmd/Ctrl+Z` / `Cmd/Ctrl+Shift+Z` navegan el
//!   historial. Con historial vacío el atajo se consume como no-op.
//!
//! El estado de verdad (modelo, coordenadas, selección e historial) es
//! independiente del árbol; el mapeo a `WidgetId` vive en el escenario
//! consumidor. Los snapshots no guardan ids: al restaurar una key borrada se
//! crea un widget nuevo con callbacks nuevos y `set_children` recupera el
//! z-order. Las keys nuevas siguen siendo monotónicas (no se rebobinan al
//! deshacer). Es una demostración, no un editor de producción: no hay resize
//! manual, persistencia, slides, texto ni multiselección.
//!
//! Límite de input: el motor deriva `EngineKey::Character` del `text` del
//! evento de winit. Si una combinación con Cmd/Ctrl llega sin texto
//! (`EngineKey::Other`), el atajo no se detecta; no se modifica el core para
//! resolverlo ni se promete comportamiento multiplataforma no probado.

#[path = "support/canvas_editor_scenario.rs"]
mod canvas_editor_scenario;

use std::process::ExitCode;

use canvas_editor_scenario::{TITLE, build_ui, clear_color};
use engine::{EngineConfig, run};

fn main() -> ExitCode {
    let config = EngineConfig {
        title: TITLE.to_string(),
        clear_color: clear_color(),
        build_ui: Some(Box::new(build_ui)),
        ..EngineConfig::default()
    };

    match run(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("canvas_editor: {error}");
            ExitCode::FAILURE
        }
    }
}
