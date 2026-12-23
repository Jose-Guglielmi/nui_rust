//! Ejemplo CLI de diagnóstico de memoria/retención del `WidgetTree` (F02-10).
//!
//! Reutiliza UN solo [`engine::WidgetTree`] durante toda la corrida y ejecuta
//! ciclos de construcción/desmontaje del mismo fixture: árbol activo de ~1000
//! widgets con texturas y canvases compartidos, más un subárbol detached que
//! usa TODOS los recursos.
//!
//! ```text
//! cargo run -p engine --example f02_mem -- [--cycles N] [--out RUTA]
//! ```
//!
//! * `--cycles N`: ciclos a ejecutar (1..=64; por defecto 3).
//! * `--out RUTA`: escribe el CSV en RUTA con `create_new`; si el archivo ya
//!   existe, falla y NO lo sobrescribe. Sin `--out`, el CSV va a stdout.
//!
//! Cada ciclo emite seis fases (`baseline`, `built`, `partial_removed`,
//! `root_removed`, `detached_removed`, `final`) con las columnas:
//!
//! ```text
//! cycle,phase,total,reachable,detached,textures,texture_payload_bytes,texture_reserved_bytes,canvases,canvas_lines,canvas_payload_bytes,canvas_reserved_bytes
//! ```
//!
//! # Alcance de las cifras
//!
//! Los bytes son SOLO de CPU de los almacenes del árbol (payload lógico y
//! capacidad reservada de los `Vec` de texturas/canvases). NO son RSS, NO son
//! memoria total del proceso, NO son GPU y NO incluyen `size_of::<WidgetTree>()`
//! ni las estructuras internas de `SlotMap`/`HashMap`. El ejemplo no ejecuta
//! `ps`, `sysctl`, `time` ni ningún subproceso. Para medir RSS real hay que
//! usar una herramienta EXTERNA y separada (p. ej. `/usr/bin/time -l`).
//!
//! Los errores de argumentos y de E/S se reportan por stderr con exit code de
//! fallo; este ejemplo no hace `panic!` por una entrada inválida.

#[path = "support/f02_mem_scenario.rs"]
mod f02_mem_scenario;

use std::env;
use std::process::ExitCode;

use f02_mem_scenario::{PHASE_COUNT, RunError, parse_args, render_csv, run_cycle, write_csv};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("f02_mem: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), RunError> {
    let config = parse_args(env::args_os().skip(1))?;
    let mut tree = engine::WidgetTree::new();
    let mut samples = Vec::with_capacity(config.cycles * PHASE_COUNT);
    for cycle in 0..config.cycles {
        samples.extend(run_cycle(&mut tree, cycle));
    }
    let csv = render_csv(&samples);
    write_csv(config.out.as_deref(), &csv)
}
