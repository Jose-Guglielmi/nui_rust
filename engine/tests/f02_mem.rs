//! Tests de integración del ejemplo `f02_mem` (F02-10): lifecycle de recursos
//! compartidos y detached, reutilización del mismo `WidgetTree` durante tres
//! ciclos, estado final a cero y parsing/escritura del CLI.
//!
//! El escenario se incluye desde `examples/support/f02_mem_scenario.rs` para
//! ejercitar exactamente el mismo fixture que el ejemplo. No hay dependencias
//! externas; la escritura de `--out` se prueba en un archivo temporal con
//! `create_new` (nunca se sobrescribe un archivo existente).

#[path = "../examples/support/f02_mem_scenario.rs"]
mod f02_mem_scenario;

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine::WidgetTree;
use engine::tree::WidgetTreeStats;

use f02_mem_scenario::{
    CANVAS_COUNT, CANVAS_LINES, CANVAS_PAYLOAD_BYTES, CSV_HEADER, CliError, DEFAULT_CYCLES,
    DETACHED_WIDGETS, MAX_CYCLES, PHASE_COUNT, PHASES, Phase, RESOURCE_USERS, RunError,
    TEXTURE_COUNT, TEXTURE_PAYLOAD_BYTES, TOTAL_WIDGETS, parse_args, render_csv, run_cycle,
    write_csv,
};

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn lifecycle_compartido_y_detached_mantiene_recursos_hasta_el_final() {
    let mut tree = WidgetTree::new();
    let [
        baseline,
        built,
        partial_removed,
        root_removed,
        detached_removed,
        final_sample,
    ] = run_cycle(&mut tree, 0);

    assert_eq!(baseline.phase, Phase::Baseline);
    assert_eq!(baseline.stats, WidgetTreeStats::default());
    assert_eq!(baseline.stats.textures.len, 0);
    assert_eq!(baseline.stats.canvases.len, 0);

    assert_eq!(built.phase, Phase::Built);
    assert_eq!(built.stats.total, TOTAL_WIDGETS);
    assert_eq!(built.stats.reachable, TOTAL_WIDGETS - DETACHED_WIDGETS);
    assert_eq!(built.stats.detached, DETACHED_WIDGETS);
    assert_eq!(built.stats.textures.len, TEXTURE_COUNT);
    assert_eq!(built.stats.textures.payload_bytes, TEXTURE_PAYLOAD_BYTES);
    assert!(
        built.stats.textures.reserved_bytes > built.stats.textures.payload_bytes,
        "el fixture reserva capacidad extra: reserved_bytes debe superar el payload"
    );
    assert_eq!(built.stats.canvases.len, CANVAS_COUNT);
    assert_eq!(built.stats.canvases.line_count, CANVAS_LINES * CANVAS_COUNT);
    assert_eq!(built.stats.canvases.payload_bytes, CANVAS_PAYLOAD_BYTES);
    assert!(
        built.stats.canvases.reserved_bytes > built.stats.canvases.payload_bytes,
        "el fixture reserva capacidad extra: reserved_bytes debe superar el payload"
    );

    // Eliminar UN usuario de una textura compartida no toca los almacenes.
    assert_eq!(partial_removed.phase, Phase::PartialRemoved);
    assert_eq!(partial_removed.stats.total, TOTAL_WIDGETS - 1);
    assert_eq!(
        partial_removed.stats.reachable,
        TOTAL_WIDGETS - DETACHED_WIDGETS - 1
    );
    assert_eq!(partial_removed.stats.detached, DETACHED_WIDGETS);
    assert_eq!(partial_removed.stats.textures, built.stats.textures);
    assert_eq!(partial_removed.stats.canvases, built.stats.canvases);

    // Sin raíz activa, todo lo vivo es detached y los recursos siguen ahí.
    assert_eq!(root_removed.phase, Phase::RootRemoved);
    assert_eq!(root_removed.stats.reachable, 0);
    assert_eq!(root_removed.stats.total, DETACHED_WIDGETS);
    assert_eq!(root_removed.stats.detached, DETACHED_WIDGETS);
    assert_eq!(root_removed.stats.textures, built.stats.textures);
    assert_eq!(root_removed.stats.canvases, built.stats.canvases);

    for sample in [detached_removed, final_sample] {
        assert_eq!(
            sample.stats,
            WidgetTreeStats::default(),
            "phase {:?} debe quedar sin widgets ni recursos CPU",
            sample.phase
        );
    }
    assert_eq!(tree.stats(), WidgetTreeStats::default());
    assert_eq!(tree.len(), 0);
    assert_eq!(tree.root(), None);
    assert!(tree.textures().is_empty());
    assert!(tree.canvases().is_empty());
}

#[test]
fn tres_ciclos_reusan_el_mismo_arbol_y_pasan_por_las_seis_fases() {
    assert_eq!(DEFAULT_CYCLES, 3);
    let mut tree = WidgetTree::new();
    let mut first_built = None;

    for cycle in 0..DEFAULT_CYCLES {
        let samples = run_cycle(&mut tree, cycle);
        assert_eq!(samples.len(), PHASE_COUNT);
        for (index, sample) in samples.iter().enumerate() {
            assert_eq!(sample.cycle, cycle);
            assert_eq!(sample.phase, PHASES[index]);
        }
        assert_eq!(samples[0].stats, WidgetTreeStats::default());
        assert_eq!(samples[1].stats.total, TOTAL_WIDGETS);
        assert_eq!(samples[3].stats.reachable, 0);
        assert_eq!(samples[3].stats.total, DETACHED_WIDGETS);
        assert_eq!(samples[4].stats, WidgetTreeStats::default());
        assert_eq!(samples[5].stats, WidgetTreeStats::default());

        match first_built {
            Some(expected) => assert_eq!(
                samples[1].stats, expected,
                "el ciclo {cycle} debe reproducir el mismo fixture"
            ),
            None => first_built = Some(samples[1].stats),
        }

        assert_eq!(
            tree.stats(),
            WidgetTreeStats::default(),
            "el árbol debe quedar vacío al terminar el ciclo {cycle}"
        );
        assert_eq!(tree.len(), 0);
        assert_eq!(
            tree.root(),
            None,
            "no debe quedar raíz tras el ciclo {cycle}"
        );
        assert!(tree.textures().is_empty());
        assert!(tree.canvases().is_empty());
    }
}

#[test]
fn csv_tiene_las_columnas_exactas_y_los_bytes_cpu_del_fixture() {
    let mut tree = WidgetTree::new();
    let csv = render_csv(&run_cycle(&mut tree, 0));
    let lines: Vec<&str> = csv.lines().collect();

    assert_eq!(lines.len(), 1 + PHASE_COUNT);
    assert_eq!(lines[0], CSV_HEADER);
    assert_eq!(
        lines[0],
        "cycle,phase,total,reachable,detached,textures,texture_payload_bytes,texture_reserved_bytes,canvases,canvas_lines,canvas_payload_bytes,canvas_reserved_bytes"
    );
    for line in &lines[1..] {
        assert_eq!(
            line.split(',').count(),
            12,
            "cada fila debe tener 12 columnas: {line}"
        );
    }

    let built: Vec<&str> = lines[2].split(',').collect();
    assert_eq!(built[0], "0");
    assert_eq!(built[1], "built");
    let parse = |index: usize| -> usize {
        built[index]
            .parse()
            .expect("las columnas numéricas del CSV parsean como usize")
    };
    assert_eq!(parse(2), TOTAL_WIDGETS);
    assert_eq!(parse(3), TOTAL_WIDGETS - DETACHED_WIDGETS);
    assert_eq!(parse(4), DETACHED_WIDGETS);
    assert_eq!(parse(5), TEXTURE_COUNT);
    assert_eq!(parse(6), TEXTURE_PAYLOAD_BYTES);
    assert!(parse(7) > TEXTURE_PAYLOAD_BYTES);
    assert_eq!(parse(8), CANVAS_COUNT);
    assert_eq!(parse(9), CANVAS_LINES * CANVAS_COUNT);
    assert_eq!(parse(10), CANVAS_PAYLOAD_BYTES);
    assert!(parse(11) > CANVAS_PAYLOAD_BYTES);

    // Los usuarios activos por recurso son dos por handle, y el detached usa
    // todos los handles (la fase built ya lo refleja en los conteos).
    assert_eq!(RESOURCE_USERS, 2 * TEXTURE_COUNT);
}

#[test]
fn cli_defaults_y_validacion_sin_panics() {
    let config = parse_args(Vec::new()).expect("sin argumentos usa los defaults");
    assert_eq!(config.cycles, DEFAULT_CYCLES);
    assert_eq!(config.out, None);

    let config =
        parse_args(args(&["--cycles", "5", "--out", "salida.csv"])).expect("flags válidos");
    assert_eq!(config.cycles, 5);
    assert_eq!(config.out, Some(PathBuf::from("salida.csv")));

    let config =
        parse_args(args(&["--cycles", &MAX_CYCLES.to_string()])).expect("el máximo es válido");
    assert_eq!(config.cycles, MAX_CYCLES);

    assert!(matches!(
        parse_args(args(&["--cycles", "0"])),
        Err(CliError::CyclesOutOfRange { value: 0, .. })
    ));
    let too_many = (MAX_CYCLES + 1).to_string();
    assert!(matches!(
        parse_args(args(&["--cycles", &too_many])),
        Err(CliError::CyclesOutOfRange { value, .. }) if value == MAX_CYCLES + 1
    ));
    assert!(matches!(
        parse_args(args(&["--cycles", "abc"])),
        Err(CliError::InvalidCycles(value)) if value == "abc"
    ));
    assert!(matches!(
        parse_args(args(&["--cycles"])),
        Err(CliError::MissingValue { flag: "--cycles" })
    ));
    assert!(matches!(
        parse_args(args(&["--cycles", "--out", "x.csv"])),
        Err(CliError::MissingValue { flag: "--cycles" })
    ));
    assert!(matches!(
        parse_args(args(&["--out"])),
        Err(CliError::MissingValue { flag: "--out" })
    ));
    assert!(matches!(
        parse_args(args(&["--out", ""])),
        Err(CliError::EmptyOutPath)
    ));
    assert!(matches!(
        parse_args(args(&["--bogus"])),
        Err(CliError::UnknownArgument(argument))
            if argument.as_os_str() == std::ffi::OsStr::new("--bogus")
    ));
    assert!(matches!(
        parse_args(args(&["posicional"])),
        Err(CliError::UnknownArgument(argument))
            if argument.as_os_str() == std::ffi::OsStr::new("posicional")
    ));
    assert!(matches!(
        parse_args(args(&["--cycles", "1", "--cycles", "2"])),
        Err(CliError::DuplicateFlag { flag: "--cycles" })
    ));
    assert!(matches!(
        parse_args(args(&["--out", "a.csv", "--out", "b.csv"])),
        Err(CliError::DuplicateFlag { flag: "--out" })
    ));
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn temp_path(tag: &str) -> PathBuf {
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "engine_f02_mem_{tag}_{}_{id}.csv",
        std::process::id()
    ))
}

#[test]
fn out_usa_create_new_y_no_sobrescribe_un_archivo_existente() {
    let path = temp_path("out");
    let _ = fs::remove_file(&path);

    write_csv(Some(path.as_path()), "primero\n").expect("crea un archivo nuevo");
    assert_eq!(
        fs::read_to_string(&path).expect("lee lo escrito"),
        "primero\n"
    );

    let error = write_csv(Some(path.as_path()), "segundo\n").expect_err("no debe sobrescribir");
    assert!(
        matches!(error, RunError::Output { path: Some(ref error_path), .. } if error_path == &path)
    );
    assert_eq!(
        fs::read_to_string(&path).expect("el contenido original sigue intacto"),
        "primero\n"
    );

    fs::remove_file(&path).expect("limpia el temporal");
}
