//! Ejemplo mínimo del observer de diagnóstico F02.
//!
//! Arranca una ventana pequeña (solo un fondo) y usa
//! [`engine::run_with_observer`] para imprimir, cada 30 intentos (y siempre en
//! un frame saltado), el estado del último frame presentado y los timings CPU
//! del intento actual.
//!
//! La animación es deliberadamente limitada: [`engine::FrameInfo::elapsed`]
//! corta el redraw encadenado a los 3 s. El ejemplo NO usa serde ni escribe
//! archivos; solo `eprintln!`.
//!
//! ```text
//! cargo run -p engine --example f02_observer
//! ```
//!
//! Los tiempos son de CPU (layout/escena/pack/submit), no de GPU, y el acquire
//! de la superficie no se atribuye a ninguna etapa (ver
//! [`engine::FrameTimings`]).

use engine::taffy::prelude::*;
use engine::{EngineConfig, EngineError, FrameInfo, Paint, WidgetTree, run_with_observer};

fn main() -> Result<(), EngineError> {
    let config = EngineConfig {
        title: "F02 observer".to_string(),
        build_ui: Some(Box::new(|tree: &mut WidgetTree| {
            // La raíz siempre llena la viewport; el hijo ocupa todo el área
            // pintable con un color sólido para que haya un draw por frame.
            let root = tree.create_widget(None, Style::default(), Paint::None);
            tree.create_widget(
                Some(root),
                Style {
                    flex_grow: 1.0,
                    ..Style::default()
                },
                Paint::Solid {
                    color: [0.10, 0.12, 0.22, 1.0],
                },
            );
        })),
        // La animación deja de encadenar redraws a los ~3 s; la ventana sigue
        // abierta esperando el cierre.
        on_frame: Some(Box::new(|_tree: &mut WidgetTree, info: FrameInfo| {
            info.elapsed < 3.0
        })),
        ..EngineConfig::default()
    };

    let mut reports = 0u64;
    run_with_observer(
        config,
        Box::new(move |report| {
            reports += 1;
            // No inundar stderr: el primer reporte, los saltos y uno de cada
            // 30 intentos.
            if reports == 1 || !report.presented || reports.is_multiple_of(30) {
                let timings = report.timings;
                eprintln!(
                    "[f02] report#{reports} presented={} draws(last)={} bytes(cur)={} \
                     atlas_layers(cur)={} color_layers(cur)={} layout={:?} scene={:?} \
                     pack={:?} submit={:?}",
                    report.presented,
                    report.stats.frame.draw_calls,
                    report.stats.resources.total_bytes,
                    report.stats.atlas.layers,
                    report.stats.atlas.color_layers,
                    timings.layout,
                    timings.scene,
                    timings.pack,
                    timings.submit,
                );
            }
        }),
    )
}
